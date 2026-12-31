//! Closing and starting Steam, and noticing when it must be left alone.

use crate::live::{self, Shown};
use crate::{Error, Result};
use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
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
    /// How long it has been running.
    age: Duration,
}

/// Whether one certain game is running.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Playing {
    No,
    Yes,
    /// Something hides what it belongs to, so it may be this game.
    Unknown,
}

/// The Proton data a process works with, as Proton itself is told.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Data {
    None,
    At(PathBuf),
    Hidden,
}

struct Seen {
    process: Process,
    data: Data,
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

    /// How long both Gaming Mode and the Steam in it have been up. Zero while either is missing.
    pub(crate) fn gaming_for(&self) -> Result<Duration> {
        Ok(self.gaming_age(&processes()?))
    }

    fn gaming_age(&self, all: &[Process]) -> Duration {
        let youngest = |test: &dyn Fn(&Process) -> bool| all.iter().filter(|p| test(p)).map(|p| p.age).min();
        youngest(&is_gaming_session).min(youngest(&|p| self.is_this_steam(p))).unwrap_or_default()
    }

    /// Whether a desktop is up and Steam on it has drawn its window, so that it will listen.
    pub(crate) fn is_desktop_ready(&self) -> Result<bool> {
        let all = processes()?;
        let has = |name: &str| all.iter().any(|p| p.name == name);
        Ok(has("plasmashell") && has("steamwebhelper"))
    }

    /// Whether this game is running, or something it left behind. MachineCove itself is a game to Steam too, so
    /// [`State::game_running`] would not do.
    pub fn playing(&self, app_id: u32) -> Playing {
        let data = self.root.join("steamapps/compatdata").join(app_id.to_string());
        let data = data.canonicalize().unwrap_or(data);
        let Ok(folders) = process_folders() else { return Playing::Unknown };
        let up = uptime().unwrap_or_default();
        let seen = |folder: PathBuf| Some(Seen { process: read_process(&folder, up)?, data: proton_data(&folder) });
        playing(&folders.into_iter().filter_map(seen).collect::<Vec<_>>(), app_id, &data)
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

fn playing(all: &[Seen], app_id: u32, data: &Path) -> Playing {
    let own = format!("AppId={app_id}");
    let is_it = |s: &Seen| {
        is_game(&s.process) && s.process.arguments.contains(&own) || matches!(&s.data, Data::At(at) if at == data)
    };
    // Linux hides a few harmless processes too, so only one that looks like a Windows program raises doubt.
    let may_be = |s: &Seen| {
        let is_program = |a: &String| a.to_ascii_lowercase().ends_with(".exe");
        s.data == Data::Hidden && (s.process.name.starts_with("wine") || s.process.arguments.iter().any(is_program))
    };
    if all.iter().any(is_it) {
        Playing::Yes
    } else if all.iter().any(may_be) {
        Playing::Unknown
    } else {
        Playing::No
    }
}

fn proton_data(process: &Path) -> Data {
    let surroundings = match fs::read(process.join("environ")) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => return Data::Hidden,
        // It has just ended.
        Err(_) => return Data::None,
    };
    let path = surroundings.split(|b| *b == 0).find_map(|v| v.strip_prefix(b"STEAM_COMPAT_DATA_PATH="));
    path.map_or(Data::None, |p| {
        let path = PathBuf::from(OsStr::from_bytes(p));
        // Steam may name it by way of `~/.steam`.
        Data::At(path.canonicalize().unwrap_or(path))
    })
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
    let up = uptime().unwrap_or_default();
    // A process that ends while we look is simply not there any more.
    Ok(process_folders()?.iter().filter_map(|folder| read_process(folder, up)).collect())
}

/// Where Linux describes each process of this user.
fn process_folders() -> Result<Vec<PathBuf>> {
    let folder = Path::new("/proc");
    let failed = |e| Error::at(folder, format!("cannot see whether Steam is running: {e}"));
    let me = fs::metadata("/proc/self").map_err(failed)?.uid();
    Ok(fs::read_dir(folder)
        .map_err(failed)?
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| n.bytes().all(|b| b.is_ascii_digit())))
        .filter(|e| e.metadata().is_ok_and(|m| m.uid() == me))
        .map(|e| e.path())
        .collect())
}

/// How long the computer has been on, asleep or not.
fn uptime() -> Option<Duration> {
    let text = fs::read_to_string("/proc/uptime").ok()?;
    Duration::try_from_secs_f64(text.split_whitespace().next()?.parse().ok()?).ok()
}

/// When a process started, counted from when the computer was turned on.
fn started(stat: &str) -> Option<Duration> {
    // The name stands in brackets and may hold anything. The start is the 22nd field, in hundredths of a second.
    let ticks: u64 = stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.parse().ok()?;
    Some(Duration::from_millis(ticks.saturating_mul(10)))
}

fn read_process(folder: &Path, up: Duration) -> Option<Process> {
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
        // One that cannot be told counts as new, which only means waiting longer.
        age: fs::read(folder.join("stat"))
            .ok()
            .and_then(|stat| started(&String::from_utf8_lossy(&stat)))
            .map_or(Duration::ZERO, |start| up.saturating_sub(start)),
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
            age: Duration::ZERO,
        }
    }

    #[test]
    fn the_age_of_gaming_mode_is_that_of_its_youngest_part() {
        let steam = LinuxSteam::new(Path::new("/nowhere"));
        let aged = |name: &str, age| Process { age: Duration::from_secs(age), ..process(name, &[], Path::new("/x")) };
        let age = |all: &[Process]| steam.gaming_age(all).as_secs();
        assert_eq!(age(&[aged("start-gamescope", 500), aged("steam", 40), aged("other", 1)]), 40);
        assert_eq!(age(&[aged("start-gamescope", 30), aged("steam", 400)]), 30);
        assert_eq!(age(&[aged("start-gamescope", 500)]), 0, "Steam is starting or gone");
        assert_eq!(age(&[]), 0);
    }

    #[test]
    fn the_age_of_a_process_is_read_from_linux() {
        let stat = "7 (a ) b) S 1 7 7 0 -1 4194304 1 2 3 4 5 6 7 8 20 0 1 0 12345 99 98";
        assert_eq!(started(stat), Some(Duration::from_millis(123_450)));
        assert_eq!(started("nonsense"), None);
        let mut child = Command::new("sleep").arg("30").spawn().unwrap();
        std::thread::sleep(Duration::from_millis(1200));
        let found = read_process(&Path::new("/proc").join(child.id().to_string()), uptime().unwrap());
        child.kill().unwrap();
        child.wait().unwrap();
        let age = found.unwrap().age.as_secs_f64();
        assert!((1.0..20.0).contains(&age), "{age}");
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
        assert!(steam.is_this_steam(&Process { program: None, ..process("steam", &[], Path::new("/x")) }));
        assert!(!steam.is_this_steam(&process("steamwebhelper", &[], Path::new("/x"))));
    }

    fn seen(name: &str, arguments: &[&str], data: Data) -> Seen {
        Seen { process: process(name, arguments, Path::new("/x")), data }
    }

    #[test]
    fn one_game_is_told_from_others() {
        let data = Path::new("/s/compatdata/5");
        let reaper = |id: &str| seen("reaper", &["reaper", "SteamLaunch", id, "--", "x"], Data::None);
        let is = |all: &[Seen]| playing(all, 5, data);
        assert_eq!(is(&[]), Playing::No);
        assert_eq!(is(&[reaper("AppId=5")]), Playing::Yes);
        assert_eq!(is(&[reaper("AppId=55")]), Playing::No, "MachineCove itself, for example");
        assert_eq!(is(&[seen("reaper", &["reaper", "AppId=5"], Data::None)]), Playing::No);
        assert_eq!(is(&[seen("ox.exe", &["ox.exe"], Data::At(data.into()))]), Playing::Yes, "left behind by the game");
        assert_eq!(is(&[seen("ox.exe", &["ox.exe"], Data::At("/s/compatdata/55".into()))]), Playing::No);
    }

    #[test]
    fn what_cannot_be_told_is_not_taken_for_a_no() {
        let is = |all: &[Seen]| playing(all, 5, Path::new("/s/compatdata/5"));
        let hidden = |name: &str, arguments: &[&str]| seen(name, arguments, Data::Hidden);
        assert_eq!(is(&[hidden("(sd-pam)", &["(sd-pam)"]), hidden("gamescope", &["gamescope"])]), Playing::No);
        assert_eq!(is(&[hidden("wineserver", &["wineserver"])]), Playing::Unknown);
        assert_eq!(is(&[hidden("a very long nam", &["Z:\\ox\\a very long name.EXE", "-x"])]), Playing::Unknown);
        let ours = seen("x", &[], Data::At("/s/compatdata/5".into()));
        assert_eq!(is(&[hidden("wineserver", &[]), ours]), Playing::Yes);
    }

    #[test]
    fn a_running_program_shows_its_proton_data_through_links_too() {
        let dir = tempfile::tempdir().unwrap();
        let steam = LinuxSteam::new(&dir.path().join("steam"));
        let data = dir.path().join("steam/steamapps/compatdata/5");
        fs::create_dir_all(&data).unwrap();
        std::os::unix::fs::symlink(dir.path().join("steam"), dir.path().join("link")).unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .env("STEAM_COMPAT_DATA_PATH", dir.path().join("link/steamapps/compatdata/5"))
            .spawn()
            .unwrap();
        // A program that starts has nothing to show for an instant.
        let surroundings = format!("/proc/{}/environ", child.id());
        while fs::read(&surroundings).unwrap().is_empty() {
            std::thread::sleep(Duration::from_millis(1));
        }
        let during = steam.playing(5);
        let other = steam.playing(6);
        child.kill().unwrap();
        child.wait().unwrap();
        assert_eq!((during, other, steam.playing(5)), (Playing::Yes, Playing::No, Playing::No));
    }
}
