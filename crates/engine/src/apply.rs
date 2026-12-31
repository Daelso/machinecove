//! Writes a plan to Steam, and takes it back out.
//!
//! Steam rewrites its files when it closes, so every change follows the same steps: check, close Steam,
//! work the change out again from what Steam has just saved, back up, write, check, start Steam.

use crate::art;
use crate::backup::{self, Backup, Copy, Details, Kind};
use crate::control::{Mode, State, SteamControl};
use crate::library::Library;
use crate::plan::{Change, Options, Plan, check_path, plan};
use crate::scan::ScanResult;
use crate::steam::Steam;
use crate::{Error, Result, files};
use machinecove_core::shortcuts::{Field, NewShortcut, Shortcuts};
use machinecove_core::{appid, compat};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

const CHECK_EVERY: Duration = Duration::from_millis(500);
/// Steam may sync saves or finish a download step before it closes.
const CLOSE_CHECKS: u32 = 180;
const START_CHECKS: u32 = 60;

const SHORTCUTS: &str = "shortcuts.vdf";
const CONFIG: &str = "config.vdf";
const LIBRARY: &str = "library.json";

/// Everything needed to work out a plan, so that it can be worked out again once Steam has closed.
pub struct Job<'a> {
    pub steam: &'a Steam,
    pub user: u32,
    /// MachineCove's own list of games.
    pub library: &'a Path,
    pub backups: &'a Path,
    pub scans: &'a [ScanResult],
    pub options: &'a Options,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Restart {
    Started,
    WasNotRunning,
    /// The change was made, but Steam has to be started by hand.
    Failed(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The backup made just before writing.
    pub backup: String,
    pub restart: Restart,
}

pub type Progress<'a> = &'a mut dyn FnMut(&str);

impl Job<'_> {
    pub fn preview(&self) -> Result<Plan> {
        plan(self.steam, self.user, &Library::load(self.library)?, self.scans, self.options)
    }
}

/// Writes `shown`, the plan the user agreed to. If closing Steam led to a different plan, nothing is
/// written.
pub fn apply(job: &Job, shown: &Plan, control: &dyn SteamControl, progress: Progress) -> Result<Outcome> {
    if !shown.problems.is_empty() {
        return Err(Error::new(shown.problems.join(" ")));
    }
    with_steam_closed(job.library, control, progress, || {
        let fresh = job.preview()?;
        if fresh.user != shown.user || fresh.changes != shown.changes || !fresh.problems.is_empty() {
            return Err(Error::new(
                "something changed since this list was made, so nothing was written; run it again to see the new list",
            ));
        }
        let changes = vec![
            Replace::new(SHORTCUTS, &fresh.shortcuts.path, Some(fresh.shortcuts.after))?,
            Replace::new(CONFIG, &fresh.config.path, Some(fresh.config.after))?,
            Replace::new(LIBRARY, job.library, Some(fresh.library.to_bytes()?))?,
        ];
        let summary = fresh.changes.iter().map(describe).collect();
        write(job.steam, job.backups, Kind::Apply, job.user, summary, &changes)
    })
}

/// A Linux program to list in Steam, such as MachineCove itself.
#[derive(Debug, Clone, Copy)]
pub struct Program<'a> {
    pub name: &'a str,
    pub exe: &'a Path,
    pub launch_options: &'a str,
}

/// The ID that [`add_program`] gives a program.
pub fn program_id(steam: &Steam, user: u32, program: &Program) -> Result<u32> {
    let list = steam.shortcuts_path(user);
    let shortcuts = Shortcuts::parse(&files::read(&list)?.unwrap_or_default()).map_err(|e| Error::at(&list, e))?;
    let taken = |id| steam.has_prefix(id) || shortcuts.find(id).is_some();
    Ok(appid::allocate(&format!("\"{}\"", program.exe.display()), program.name, taken))
}

/// Adds a Linux program to Steam. [`undo`] takes it out again.
pub fn add_program(
    steam: &Steam,
    user: u32,
    library: &Path,
    backups: &Path,
    program: &Program,
    control: &dyn SteamControl,
    progress: Progress,
) -> Result<Outcome> {
    if !program.exe.is_absolute() || !program.exe.is_file() {
        return Err(Error::at(program.exe, "there is no such program"));
    }
    let (Some(path), Some(folder)) = (program.exe.to_str(), program.exe.parent()) else {
        return Err(Error::at(program.exe, "Steam cannot store this name"));
    };
    check_path(path)?;
    let exe = format!("\"{path}\"");
    let list = steam.shortcuts_path(user);
    let app_id = program_id(steam, user, program)?;
    let with_program = || {
        let mut shortcuts =
            Shortcuts::parse(&files::read(&list)?.unwrap_or_default()).map_err(|e| Error::at(&list, e))?;
        let all = shortcuts.list();
        if all.iter().any(|s| s.exe == exe) {
            return Err(Error::at(program.exe, "already in Steam"));
        }
        shortcuts.add(&NewShortcut {
            app_id,
            name: program.name.into(),
            exe: exe.clone(),
            start_dir: format!("\"{}\"", folder.display()),
            icon: art::icon_file(steam, user, app_id).to_str().unwrap_or_default().to_string(),
            launch_options: program.launch_options.into(),
        });
        Ok(shortcuts.to_bytes())
    };
    with_program()?;
    with_steam_closed(library, control, progress, || {
        let changes = [
            Replace::new(SHORTCUTS, &list, Some(with_program()?))?,
            Replace::new(CONFIG, &steam.config_path(), files::read(&steam.config_path())?)?,
            Replace::new(LIBRARY, library, files::read(library)?)?,
        ];
        write(steam, backups, Kind::Apply, user, vec![format!("added {}", program.name)], &changes)
    })
}

/// The newest apply that is still in effect.
pub fn last_apply(steam: &Steam, backups: &Path) -> Result<Backup> {
    backup::list(backups)?
        .into_iter()
        .find(|b| b.details.kind == Kind::Apply && !b.details.undone && b.details.steam == steam.root)
        .ok_or_else(|| Error::new("there is nothing to undo"))
}

/// Takes back the last apply. Whatever else has changed since then stays.
pub fn undo(
    steam: &Steam,
    library: &Path,
    backups: &Path,
    control: &dyn SteamControl,
    progress: Progress,
) -> Result<Outcome> {
    let target = last_apply(steam, backups)?;
    let user = target.details.user;
    let outcome = with_steam_closed(library, control, progress, || {
        let shortcuts = reverted(backups, &target.id, SHORTCUTS, &steam.shortcuts_path(user), |now, before, after| {
            let parse = |b| Shortcuts::parse(b).map_err(|e| Error::new(format!("{SHORTCUTS}: {e}")));
            Ok(parse(now)?.reverted(&parse(before)?, &parse(after)?).to_bytes())
        })?;
        let config = reverted(backups, &target.id, CONFIG, &steam.config_path(), |now, before, after| {
            compat::reverted(now, before, after).map_err(|e| Error::new(format!("{CONFIG}: {e}")))
        })?;
        let own = reverted(backups, &target.id, LIBRARY, library, |now, before, after| {
            let parse = |b| Library::parse(b, library);
            parse(now)?.reverted(&parse(before)?, &parse(after)?).to_bytes()
        })?;
        let summary = target.details.summary.iter().map(|s| format!("undone: {s}")).collect();
        write(steam, backups, Kind::Undo, user, summary, &[shortcuts, config, own])
    })?;
    backup::mark_undone(backups, &target)?;
    Ok(outcome)
}

/// Puts back the complete files from before a backup's change, whatever has happened since. For when
/// a file is damaged; [`undo`] is the gentler choice.
pub fn whole_files(
    steam: &Steam,
    library: &Path,
    backups: &Path,
    id: &str,
    control: &dyn SteamControl,
    progress: Progress,
) -> Result<Outcome> {
    let target = backup::find(backups, id)?;
    if target.details.steam != steam.root {
        return Err(Error::new(format!("backup {} belongs to {}", target.id, target.details.steam.display())));
    }
    let user = target.details.user;
    // This backup's change, and every later one, is about to disappear.
    let gone: Vec<Backup> = {
        let all = backup::list(backups)?;
        let end = all.iter().position(|b| b.id == target.id).map_or(0, |at| at + 1);
        all.into_iter().take(end).filter(|b| !b.details.undone).collect()
    };
    let outcome = with_steam_closed(library, control, progress, || {
        let from = |name, path: &Path| Replace::new(name, path, backup::read(backups, &target.id, name)?.before);
        let changes = [
            from(SHORTCUTS, &steam.shortcuts_path(user))?,
            from(CONFIG, &steam.config_path())?,
            from(LIBRARY, library)?,
        ];
        write(steam, backups, Kind::Restore, user, vec![format!("restored backup {}", target.id)], &changes)
    })?;
    for old in &gone {
        backup::mark_undone(backups, old)?;
    }
    Ok(outcome)
}

/// Refuses when Steam cannot be closed right now.
pub fn check_ready(control: &dyn SteamControl) -> Result<State> {
    let state = control.state()?;
    if state.mode == Mode::Gaming {
        return Err(Error::new(
            "this has to be done in Desktop Mode, because Steam must close for a moment. Hold the power button and choose \"Switch to Desktop\".",
        ));
    }
    if state.game_running {
        return Err(Error::new("a game is running; close it first"));
    }
    Ok(state)
}

/// Closes Steam, runs `work`, and starts Steam again however that went.
fn with_steam_closed(
    library: &Path,
    control: &dyn SteamControl,
    progress: Progress,
    work: impl FnOnce() -> Result<String>,
) -> Result<Outcome> {
    let state = check_ready(control)?;
    let _lock = lock(library)?;
    if state.steam_running {
        progress("Closing Steam");
        control.ask_to_close()?;
        if !becomes(control, false, CLOSE_CHECKS)? {
            return Err(Error::new("Steam did not close, so nothing was changed. Close it yourself and try again."));
        }
    }
    progress("Writing the changes");
    let result = work();
    if !state.steam_running {
        return result.map(|backup| Outcome { backup, restart: Restart::WasNotRunning });
    }
    progress("Starting Steam");
    let restart = match control.start().and_then(|()| becomes(control, true, START_CHECKS)) {
        Ok(true) => Restart::Started,
        Ok(false) => Restart::Failed("Steam did not start".into()),
        Err(e) => Restart::Failed(e.0),
    };
    match (result, restart) {
        (Ok(backup), restart) => Ok(Outcome { backup, restart }),
        (Err(e), Restart::Failed(why)) => Err(Error::new(format!("{e}. Please also start Steam yourself: {why}"))),
        (Err(e), _) => Err(e),
    }
}

fn becomes(control: &dyn SteamControl, running: bool, checks: u32) -> Result<bool> {
    for _ in 0..checks {
        if control.state()?.steam_running == running {
            return Ok(true);
        }
        control.wait(CHECK_EVERY);
    }
    Ok(false)
}

/// Keeps a second copy of MachineCove from writing at the same time. Released when the file closes.
fn lock(library: &Path) -> Result<File> {
    let path = library.with_file_name("lock");
    let open = || {
        if let Some(folder) = path.parent() {
            std::fs::create_dir_all(folder)?;
        }
        File::create(&path)
    };
    let file = open().map_err(|e| Error::at(&path, e))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(Error::new("MachineCove is already making changes")),
        Err(std::fs::TryLockError::Error(e)) => Err(Error::at(&path, e)),
    }
}

/// A file and its new contents. `None` means no file.
struct Replace {
    name: &'static str,
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

impl Replace {
    fn new(name: &'static str, path: &Path, after: Option<Vec<u8>>) -> Result<Self> {
        let before = files::read(path)?;
        // An empty result for a file that does not exist means it is still not needed.
        let after = after.filter(|a| !(a.is_empty() && before.is_none()));
        Ok(Self { name, path: path.to_path_buf(), before, after })
    }
}

/// Backs up, then writes every file, or puts them all back.
fn write(
    steam: &Steam,
    backups: &Path,
    kind: Kind,
    user: u32,
    summary: Vec<String>,
    changes: &[Replace],
) -> Result<String> {
    let copies: Vec<Copy> =
        changes.iter().map(|c| Copy { name: c.name, before: c.before.clone(), after: c.after.clone() }).collect();
    let details = Details { kind, user, steam: steam.root.clone(), summary, undone: false };
    let id = backup::create(backups, &details, &copies)?;

    let write_all = || {
        for c in changes.iter().filter(|c| c.before != c.after) {
            files::put_back(&c.path, c.after.as_deref())?;
            if files::read(&c.path)? != c.after {
                return Err(Error::at(&c.path, "the file does not hold what was written"));
            }
        }
        Ok(())
    };
    let Err(error) = write_all() else {
        backup::prune(backups);
        return Ok(id);
    };
    let mut stuck = Vec::new();
    for c in changes {
        if files::read(&c.path).ok().as_ref() != Some(&c.before)
            && files::put_back(&c.path, c.before.as_deref()).is_err()
        {
            stuck.push(c.path.display().to_string());
        }
    }
    if stuck.is_empty() {
        // The change never took effect, so there is nothing in it to undo.
        let _ = backup::mark_undone(backups, &Backup { id, details });
        return Err(Error::new(format!("{error}. Everything was put back as it was")));
    }
    Err(Error::new(format!(
        "{error}. These files could not be put back: {}. Their earlier contents are in {}",
        stuck.join(", "),
        backups.join(id).display()
    )))
}

/// The file at `path` without a backup's change. Untouched since then, it gets its exact old contents.
fn reverted(
    backups: &Path,
    id: &str,
    name: &'static str,
    path: &Path,
    merge: impl FnOnce(&[u8], &[u8], &[u8]) -> Result<Vec<u8>>,
) -> Result<Replace> {
    let copy = backup::read(backups, id, name)?;
    let now = files::read(path)?;
    let after = if now == copy.after {
        copy.before
    } else {
        let part = |v: &Option<Vec<u8>>| v.clone().unwrap_or_default();
        Some(merge(&part(&now), &part(&copy.before), &part(&copy.after))?)
    };
    Replace::new(name, path, after)
}

fn describe(change: &Change) -> String {
    match change {
        Change::Add { title, .. } => format!("added {title}"),
        Change::Update { title, field, .. } => {
            let what = match field {
                Field::Name => "title",
                Field::Exe => "program",
                Field::StartDir => "start folder",
                Field::Icon => "icon",
                Field::LaunchOptions => "launch options",
            };
            format!("changed the {what} of {title}")
        }
        Change::TakeOver { title, .. } => format!("started managing {title}"),
        Change::SetTool { title, to, .. } => format!("set {title} to {to}"),
        Change::Remove { title, .. } => format!("removed {title}"),
    }
}
