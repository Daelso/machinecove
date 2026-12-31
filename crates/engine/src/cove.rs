//! The whole job for one Steam account: the change to Steam's files together with the pictures.

use crate::album::{Album, Set, Standing, Titled};
use crate::apply::{self, Job, Outcome, Program, Progress};
use crate::art::{self, Kind, Look, Picture};
use crate::backup;
use crate::control::SteamControl;
use crate::library::Game;
use crate::live::Shown;
use crate::plan::{Options, Plan};
use crate::scan::ScanResult;
use crate::steam::Steam;
use crate::web::Download;
use crate::{Error, Result};
use machinecove_core::shortcuts::Shortcuts;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub struct Cove<'a> {
    pub steam: &'a Steam,
    pub user: u32,
    /// MachineCove's own files.
    pub data: &'a Path,
    pub album: &'a Album,
    pub web: &'a (dyn Download + Sync),
    pub control: &'a dyn SteamControl,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// `None` if only pictures were missing, which needs no change to Steam's own files.
    pub outcome: Option<Outcome>,
    /// How many games got new pictures.
    pub pictures: usize,
    /// Whether Steam shows them already. If not, it does after its next start.
    pub shown: bool,
}

/// What came of a new choice of pictures for one game.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dressed {
    /// The game is not in Steam yet. Its pictures go along when it is added.
    NotYet,
    /// The user set a cover in Steam, so nothing was changed.
    Theirs,
    Done {
        /// Whether Steam shows it already. If not, it does after its next start.
        shown: bool,
        /// Some pictures have to wait until the store can be reached.
        offline: bool,
    },
}

impl Cove<'_> {
    pub fn library(&self) -> PathBuf {
        library(self.data)
    }

    pub fn backups(&self) -> PathBuf {
        backups(self.data)
    }

    pub fn preview(&self, scans: &[ScanResult], options: &Options) -> Result<Plan> {
        self.with_job(scans, options, |job| job.preview())
    }

    fn with_job<T>(&self, scans: &[ScanResult], options: &Options, f: impl FnOnce(&Job) -> Result<T>) -> Result<T> {
        let (library, backups) = (self.library(), self.backups());
        f(&Job { steam: self.steam, user: self.user, library: &library, backups: &backups, scans, options })
    }

    /// The games that will be in Steam after this plan and have no picture there yet.
    pub fn wanting(&self, plan: &Plan) -> Vec<Titled> {
        self.album.wanting(self.steam, self.user, &titles(plan))
    }

    /// Finds and places the pictures. `step` hears how many of how many are done.
    pub fn illustrate(&self, plan: &Plan, step: &(dyn Fn(usize, usize) + Sync)) -> Result<usize> {
        let games = self.wanting(plan);
        let done = AtomicUsize::new(0);
        let sets: Vec<Set> = self.album.gather(self.steam, self.user, &games, self.web, &|| {
            step(done.fetch_add(1, Ordering::Relaxed) + 1, games.len());
        });
        self.album.place(self.steam, self.user, &sets)
    }

    /// Asks a running Steam to show the pictures of these games now, and tells whether it did.
    pub fn show(&self, games: &[Titled]) -> bool {
        let running = self.control.state().is_ok_and(|s| s.steam_running);
        let shown: Vec<Shown> = games.iter().flat_map(|g| self.pictures(g.app_id, &g.title, &Kind::ALL)).collect();
        running && !shown.is_empty() && self.control.show(&shown).is_ok()
    }

    fn pictures(&self, app_id: u32, title: &str, kinds: &[Kind]) -> Vec<Shown> {
        let shown = |kind: &Kind| {
            let file = art::in_steam(self.steam, self.user, app_id, *kind)?;
            Some(Shown { app_id, title: title.to_string(), kind: *kind, file })
        };
        // Steam only looks at icons when it starts.
        kinds.iter().filter(|k| **k != Kind::Icon).filter_map(shown).collect()
    }

    /// Gives one game the pictures the user just chose for it. Steam's own lists stay as they are, so Steam can
    /// keep running.
    pub fn dress(&self, plan: &Plan, place: &Path) -> Result<Dressed> {
        let list = &plan.shortcuts;
        let now = Shortcuts::parse(&list.before).map_err(|e| Error::at(&list.path, e))?.list();
        let game = plan.library.games.iter().find(|g| g.place == place && g.written.contains_key(&plan.user));
        let Some((game, shortcut)) = game.and_then(|g| Some((g, now.iter().find(|s| s.app_id == g.app_id)?))) else {
            return Ok(Dressed::NotYet);
        };
        if self.album.standing(self.steam, self.user, game.app_id) == Standing::Theirs {
            return Ok(Dressed::Theirs);
        }
        let there = |kind: &Kind| art::in_steam(self.steam, self.user, game.app_id, *kind).is_some();
        let before: Vec<Kind> = Kind::ALL.into_iter().filter(there).collect();
        let sets = self.album.gather(self.steam, self.user, &[titled(game, plan)], self.web, &|| {});
        self.album.place(self.steam, self.user, &sets)?;
        // The cover in any case: Steam may not have noticed it the last time.
        let mut kinds: Vec<Kind> = sets.iter().flat_map(|s| s.kinds()).copied().collect();
        if !kinds.contains(&Kind::Cover) {
            kinds.push(Kind::Cover);
        }
        // Steam takes new pictures while it runs, but goes on showing one that is gone.
        let gone = before.iter().any(|kind| !there(kind));
        // Under the name Steam knows, which may be about to change.
        let pictures = self.pictures(game.app_id, &shortcut.name, &kinds);
        let running = self.control.state().is_ok_and(|s| s.steam_running);
        let taken = running && !pictures.is_empty() && self.control.show(&pictures).is_ok();
        Ok(Dressed::Done { shown: taken && !gone, offline: sets.iter().any(Set::is_offline) })
    }

    /// Writes a plan the user agreed to. Missing pictures never stop it.
    pub fn apply(&self, scans: &[ScanResult], options: &Options, plan: &Plan, progress: Progress) -> Result<Done> {
        if !plan.problems.is_empty() {
            return Err(Error::new(plan.problems.join(" ")));
        }
        if !plan.changes.is_empty() {
            apply::check_ready(self.control)?;
        }
        let games = self.wanting(plan);
        if !games.is_empty() {
            progress("Finding pictures");
        }
        // In place before Steam starts again, so that it shows them right away.
        let pictures = self.illustrate(plan, &|_, _| {}).unwrap_or(0);
        if plan.changes.is_empty() {
            return Ok(Done { outcome: None, pictures, shown: pictures > 0 && self.show(&games) });
        }
        let result = self.with_job(scans, options, |job| apply::apply(job, plan, self.control, progress));
        let _ = self.album.tidy(self.steam, self.user);
        result.map(|outcome| Done { outcome: Some(outcome), pictures, shown: true })
    }

    pub fn undo(&self, progress: Progress) -> Result<Outcome> {
        // The last change may have been for another account.
        let user = apply::last_apply(self.steam, &self.backups())?.details.user;
        let result = apply::undo(self.steam, &self.library(), &self.backups(), self.control, progress);
        let _ = self.album.tidy(self.steam, user);
        result
    }

    pub fn restore(&self, backup: &str, progress: Progress) -> Result<Outcome> {
        let user = backup::find(&self.backups(), backup)?.details.user;
        let result = apply::whole_files(self.steam, &self.library(), &self.backups(), backup, self.control, progress);
        let _ = self.album.tidy(self.steam, user);
        result
    }

    /// Puts MachineCove itself in Steam, with its own pictures.
    pub fn add_self(&self, exe: &Path, progress: Progress) -> Result<Outcome> {
        let program = Program { name: OWN_NAME, exe, launch_options: "" };
        apply::check_ready(self.control)?;
        let game = Titled {
            app_id: apply::program_id(self.steam, self.user, &program)?,
            title: OWN_NAME.into(),
            look: Look::default(),
            exe: None,
        };
        let _ = self.album.place(self.steam, self.user, &[Set::ready(game, own_pictures())]);
        let (library, backups) = (self.library(), self.backups());
        let result = apply::add_program(self.steam, self.user, &library, &backups, &program, self.control, progress);
        let _ = self.album.tidy(self.steam, self.user);
        result
    }
}

const OWN_NAME: &str = "MachineCove";

fn own_pictures() -> Vec<Picture> {
    let all: [(Kind, &[u8]); 5] = [
        (Kind::Cover, include_bytes!("../art/cover.png")),
        (Kind::Wide, include_bytes!("../art/wide.png")),
        (Kind::Hero, include_bytes!("../art/hero.png")),
        (Kind::Logo, include_bytes!("../art/logo.png")),
        (Kind::Icon, include_bytes!("../art/icon.png")),
    ];
    all.into_iter().map(|(kind, bytes)| Picture { kind, bytes: bytes.to_vec() }).collect()
}

pub fn library(data: &Path) -> PathBuf {
    data.join("library.json")
}

pub fn backups(data: &Path) -> PathBuf {
    data.join("backups")
}

fn titles(plan: &Plan) -> Vec<Titled> {
    let here = plan.library.games.iter().filter(|g| g.written.contains_key(&plan.user) && plan.in_steam(g.app_id));
    here.map(|g| titled(g, plan)).collect()
}

fn titled(game: &Game, plan: &Plan) -> Titled {
    Titled {
        app_id: game.app_id,
        title: game.title_edit.clone().unwrap_or_else(|| game.title.clone()),
        look: plan.looks.get(&game.place).cloned().unwrap_or_default(),
        exe: Some(game.exe_edit.as_ref().unwrap_or(&game.exe).clone()),
    }
}
