//! Changes that MachineCove's window cannot make itself, because Steam started it and has to close.
//! A helper outside Steam makes them once the window has closed, and leaves a report for next time.

use crate::album::Album;
use crate::apply::{Outcome, Restart};
use crate::control::{LinuxSteam, State, SteamControl, on_path};
use crate::cove::{Cove, library};
use crate::library::Library;
use crate::live::Shown;
use crate::plan::Change;
use crate::scan::{ScanOptions, scan};
use crate::settings::Settings;
use crate::trip::{SETTLED, Session, trip};
use crate::web::{Lookups, Web};
use crate::{Error, Result, files, here};
use machinecove_core::shortcuts::Field;
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Errand {
    /// Make the changes the user has seen, known by [`crate::plan::Plan::fingerprint`].
    Apply(String),
    Undo,
    /// Put MachineCove itself in Steam.
    AddSelf,
}

impl Errand {
    pub fn parse(words: &[String]) -> Option<Self> {
        match words.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
            ["apply", seen] => Some(Self::Apply(seen.to_string())),
            ["undo"] => Some(Self::Undo),
            ["add-self"] => Some(Self::AddSelf),
            _ => None,
        }
    }

    fn words(&self) -> Vec<&str> {
        match self {
            Self::Apply(seen) => vec!["apply", seen],
            Self::Undo => vec!["undo"],
            Self::AddSelf => vec!["add-self"],
        }
    }
}

/// How an errand went, for the window to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub worked: bool,
    pub text: String,
}

fn report_file(data: &Path) -> PathBuf {
    data.join("report.json")
}

/// The report of the last errand, which is then forgotten.
pub fn take_report(data: &Path) -> Option<Report> {
    let path = report_file(data);
    let report = serde_json::from_slice(&files::read(&path).ok()??).ok();
    let _ = files::put_back(&path, None);
    report
}

fn leave_report(data: &Path, result: &Result<String>) -> Result<()> {
    let report = match result {
        Ok(text) => Report { worked: true, text: text.clone() },
        Err(e) => Report { worked: false, text: e.to_string() },
    };
    files::replace(&report_file(data), &serde_json::to_vec(&report).map_err(|e| Error::new(e.to_string()))?)
}

/// How long a trip to Desktop Mode would still wait for Steam to settle. See [`SETTLED`].
pub fn rest() -> Result<Duration> {
    let steam = LinuxSteam::new(&here::find_steam()?.root);
    Ok(if steam.is_gaming()? { SETTLED.saturating_sub(steam.gaming_for()?) } else { Duration::ZERO })
}

/// Starts the helper. The caller must close right away.
pub fn send(errand: &Errand) -> Result<()> {
    let status = outside(&["--collect"]).arg(here::program()?).arg("errand").args(errand.words()).status();
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err(Error::new("the helper that talks to Steam could not be started, so nothing was changed")),
    }
}

/// A command that runs as a service of its own, so it goes on when Steam or the session closes.
fn outside(options: &[&str]) -> Command {
    let mut command = here::command("systemd-run");
    command.args(["--user", "--quiet"]).args(options).arg("--");
    command
}

/// The helper itself.
pub fn run(errand: &Errand) -> Result<()> {
    let data = here::data_folder()?;
    let _ = take_report(&data);
    let steam = here::find_steam()?;
    let session = LinuxSession { steam: LinuxSteam::new(&steam.root) };
    let gaming = session.is_gaming()?;
    let result = trip(&session, || {
        if !gaming {
            return carry_out(errand, false);
        }
        // Started afresh, so that it belongs to the desktop that is there now.
        let mut command = outside(&["--collect", "--wait"]);
        command.arg(here::program()?).args(["errand", "--on-desktop"]).args(errand.words());
        let status = command.status();
        let report = take_report(&data).ok_or_else(|| {
            Error::new(format!(
                "the helper on the desktop stopped early: {}",
                status.map_or_else(|e| e.to_string(), |s| s.to_string())
            ))
        })?;
        if report.worked { Ok(report.text) } else { Err(Error::new(report.text)) }
    });
    leave_report(&data, &result)
}

/// The part of a trip that happens in Desktop Mode.
pub fn run_on_desktop(errand: &Errand) -> Result<()> {
    leave_report(&here::data_folder()?, &carry_out(errand, true))
}

fn carry_out(errand: &Errand, returning: bool) -> Result<String> {
    let (data, steam) = (here::data_folder()?, here::find_steam()?);
    let settings = Settings::load(&here::settings_file(&data))?;
    let users = steam.users()?;
    let last = settings.user.or(Library::load(&library(&data))?.last_user);
    let user = here::usual_user(&users, last)?.id;
    let lookups = Lookups::new(settings.lookups);
    let album = Album::new(&data, &here::cache_folder()?, &lookups);
    let real = LinuxSteam::new(&steam.root);
    let control = Returning { real: &real, returning, started: Cell::new(false) };
    let web = Web::brief(&lookups);
    let cove = Cove { steam: &steam, user, data: &data, album: &album, web: &web, control: &control };
    perform(&cove, &settings, errand, &mut |_| {})
}

/// Does an errand, and says in one or two sentences what came of it.
pub fn perform(cove: &Cove, settings: &Settings, errand: &Errand, progress: &mut dyn FnMut(&str)) -> Result<String> {
    match errand {
        Errand::Apply(seen) => {
            let scans = scan(&settings.folders, &ScanOptions::usual(cove.data));
            let options = settings.options();
            let plan = cove.preview(&scans, &options)?;
            if plan.fingerprint() != *seen {
                return Err(Error::new(
                    "Something changed since you looked, so nothing was written. Look at the list and try again.",
                ));
            }
            let done = cove.apply(&scans, &options, &plan, progress)?;
            Ok(done.outcome.as_ref().map_or_else(|| pictures(done.pictures, done.shown), |o| told(&plan.changes, o)))
        }
        Errand::Undo => Ok(format!("The last change was taken back.{}", restarted(&cove.undo(progress)?))),
        Errand::AddSelf => {
            let outcome = cove.add_self(&here::program()?, progress)?;
            Ok(format!("MachineCove is in Steam now.{}", restarted(&outcome)))
        }
    }
}

fn told(changes: &[Change], outcome: &Outcome) -> String {
    // Counted as the window lists them, where all new icons are one line.
    let is_icon = |c: &&Change| matches!(c, Change::Update { field: Field::Icon, .. });
    let icons = changes.iter().filter(is_icon).count();
    let changes = changes.len() - icons + usize::from(icons > 0);
    let what = if changes == 1 { "1 change was".to_string() } else { format!("{changes} changes were") };
    format!("{what} made in Steam.{} You can take this back in the menu.", restarted(outcome))
}

fn restarted(outcome: &Outcome) -> String {
    match &outcome.restart {
        Restart::Started | Restart::WasNotRunning => String::new(),
        Restart::Failed(why) => format!(" Please start Steam yourself: {why}."),
    }
}

pub fn pictures(count: usize, shown: bool) -> String {
    match count {
        0 => "Steam already has every picture.".into(),
        1 if shown => "1 game got its pictures.".into(),
        1 => "1 game got its pictures. Steam shows them after its next start.".into(),
        n if shown => format!("{n} games got their pictures."),
        n => format!("{n} games got their pictures. Steam shows them after its next start."),
    }
}

/// Steam starts by itself on the way back to Gaming Mode, so it is not started on the desktop.
struct Returning<'a> {
    real: &'a LinuxSteam,
    returning: bool,
    started: Cell<bool>,
}

impl SteamControl for Returning<'_> {
    fn show(&self, pictures: &[Shown]) -> Result<()> {
        self.real.show(pictures)
    }

    fn state(&self) -> Result<State> {
        let state = self.real.state()?;
        Ok(State { steam_running: state.steam_running || self.started.get(), ..state })
    }
    fn ask_to_close(&self) -> Result<()> {
        self.real.ask_to_close()
    }
    fn start(&self) -> Result<()> {
        self.started.set(self.returning);
        if self.returning { Ok(()) } else { self.real.start() }
    }
    fn wait(&self, time: Duration) {
        self.real.wait(time);
    }
}

struct LinuxSession {
    steam: LinuxSteam,
}

impl LinuxSession {
    fn switch(&self, mode: &str, older: &str) -> Result<()> {
        let mut command = match (on_path("steamosctl"), on_path("steamos-session-select")) {
            (Ok(tool), _) => {
                let mut c = here::command(tool);
                c.arg(mode);
                c
            }
            (_, Ok(tool)) => {
                let mut c = here::command(tool);
                c.arg(older);
                c
            }
            _ => return Err(Error::new("this system has no command for changing between Gaming and Desktop Mode")),
        };
        match command.status() {
            Ok(s) if s.success() => Ok(()),
            Ok(s) => Err(Error::new(format!("changing the mode failed ({s})"))),
            Err(e) => Err(Error::new(format!("changing the mode failed: {e}"))),
        }
    }
}

impl Session for LinuxSession {
    fn is_gaming(&self) -> Result<bool> {
        self.steam.is_gaming()
    }
    fn gaming_for(&self) -> Result<Duration> {
        self.steam.gaming_for()
    }
    fn game_running(&self) -> Result<bool> {
        Ok(self.steam.state()?.game_running)
    }
    fn desktop_ready(&self) -> Result<bool> {
        self.steam.is_desktop_ready()
    }
    fn to_desktop(&self) -> Result<()> {
        self.switch("switch-to-desktop-mode", "plasma")
    }
    fn to_gaming(&self) -> Result<()> {
        self.switch("switch-to-game-mode", "gamescope")
    }
    fn wait(&self, time: Duration) {
        std::thread::sleep(time);
    }
}
