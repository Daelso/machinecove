//! The whole job for one Steam account: the change to Steam's files together with the pictures.

use crate::album::{Album, Set, Titled};
use crate::apply::{self, Job, Outcome, Program, Progress};
use crate::control::SteamControl;
use crate::plan::{Options, Plan};
use crate::scan::ScanResult;
use crate::steam::Steam;
use crate::web::Download;
use crate::{Error, Result};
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

    /// Writes a plan the user agreed to. Missing pictures never stop it.
    pub fn apply(&self, scans: &[ScanResult], options: &Options, plan: &Plan, progress: Progress) -> Result<Done> {
        if !plan.problems.is_empty() {
            return Err(Error::new(plan.problems.join(" ")));
        }
        if !plan.changes.is_empty() {
            apply::check_ready(self.control)?;
        }
        if !self.wanting(plan).is_empty() {
            progress("Finding pictures");
        }
        // In place before Steam starts again, so that it shows them right away.
        let pictures = self.illustrate(plan, &|_, _| {}).unwrap_or(0);
        if plan.changes.is_empty() {
            return Ok(Done { outcome: None, pictures });
        }
        let result = self.with_job(scans, options, |job| apply::apply(job, plan, self.control, progress));
        let _ = self.album.tidy(self.steam, self.user);
        result.map(|outcome| Done { outcome: Some(outcome), pictures })
    }

    pub fn undo(&self, progress: Progress) -> Result<Outcome> {
        let result = apply::undo(self.steam, &self.library(), &self.backups(), self.control, progress);
        let _ = self.album.tidy(self.steam, self.user);
        result
    }

    pub fn restore(&self, backup: &str, progress: Progress) -> Result<Outcome> {
        let result = apply::whole_files(self.steam, &self.library(), &self.backups(), backup, self.control, progress);
        let _ = self.album.tidy(self.steam, self.user);
        result
    }

    pub fn add_program(&self, program: &Program, progress: Progress) -> Result<Outcome> {
        let (library, backups) = (self.library(), self.backups());
        apply::add_program(self.steam, self.user, &library, &backups, program, self.control, progress)
    }
}

pub fn library(data: &Path) -> PathBuf {
    data.join("library.json")
}

pub fn backups(data: &Path) -> PathBuf {
    data.join("backups")
}

fn titles(plan: &Plan) -> Vec<Titled> {
    let here = plan.library.games.iter().filter(|g| g.written.contains_key(&plan.user) && plan.in_steam(g.app_id));
    here.map(|g| Titled { app_id: g.app_id, title: g.title_edit.clone().unwrap_or_else(|| g.title.clone()) }).collect()
}
