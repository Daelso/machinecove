//! What MachineCove's own records of installs say about the folders that a scan meets.
//!
//! Records never make a scan fail or wait. One that cannot be read says nothing, so its game is judged by its files.

use crate::installs::{Case, Installed, Installs, Unsettled, WORK_FOLDER};
use crate::offer::Aside;
use crate::scan::name_of;
use machinecove_core::detect::Verdict;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Read once for each scan, because an install may end at any time.
#[derive(Debug, Clone, Default)]
pub struct Noted {
    /// By the game's folder, without links in its path. So is the next one.
    finished: HashMap<PathBuf, Installed>,
    unsettled: HashMap<PathBuf, Unclear>,
    /// The installs that did not come to their end and whose records can be read.
    ids: HashSet<String>,
    is_busy: bool,
    problems: Vec<String>,
}

/// A game's folder that has something open about its install.
#[derive(Debug, Clone)]
pub(crate) struct Unclear {
    /// Set if the folder must not be judged by its files.
    pub verdict: Option<Verdict>,
    /// Set if the user has something to decide.
    pub install: Option<Unsettled>,
}

/// What is noted about one folder, or about one around it.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Note<'a> {
    /// Changes up to this time belong to the install.
    pub finished: Option<SystemTime>,
    pub unclear: Option<&'a Unclear>,
}

/// What is noted about a folder and all that is in it.
pub(crate) struct Around<'a> {
    noted: &'a Noted,
    place: &'a Path,
    /// `None` if there are no notes to look through.
    real: Option<PathBuf>,
}

impl Noted {
    /// The folder is the one for MachineCove's own files.
    pub fn read(data: &Path) -> Self {
        let mut noted = Self::default();
        // Most people never installed anything. Then there is nothing to read, and no lock file to make.
        if matches!(fs::exists(data.join("installs")), Ok(false)) {
            return noted;
        }
        let installs = Installs { data, folders: &[], free: &|_| Ok(0), now: &SystemTime::now };
        // Asked first, because an install that ends in between would otherwise look like one that was left behind.
        noted.is_busy = installs.is_busy();
        match installs.look() {
            Ok(all) => all.into_iter().for_each(|one| noted.take(one)),
            Err(e) => {
                noted.problems.push(e.to_string());
                return noted;
            }
        }
        match installs.finished() {
            Ok(all) => {
                // A time that is still to come is from a clock that was wrong, and would hide every change until then.
                let now = SystemTime::now();
                let past = all.into_iter().filter(|one| one.at <= now);
                noted.finished = past.map(|one| (real(&one.place), one)).collect();
            }
            Err(e) => noted.problems.push(e.to_string()),
        }
        noted
    }

    /// The one place that says what each state of an install means for the list of games.
    fn take(&mut self, one: Unsettled) {
        let (verdict, is_for_the_user) = match &one.what {
            Case::Interrupted { .. } | Case::Complete if self.is_busy => (Some(Verdict::Installing), false),
            Case::Interrupted { .. } => (Some(Verdict::Interrupted), true),
            // The game counts. Another copy at work may be deleting the rest right now.
            Case::InstallerLeft(_) => (None, !self.is_busy),
            // The user kept the folder, so it is a game like any other.
            Case::Leftover(_) => (None, true),
            Case::Trouble(why) => {
                self.problems.push(format!("{}: {why}", one.title));
                (None, false)
            }
            Case::Unreadable(why) => {
                self.problems.push(why.clone());
                return;
            }
            // There is no such folder, it is not from this install, or it has all its files.
            Case::Unfinished | Case::Complete | Case::Over | Case::Missing | Case::InstallerGone => (None, false),
        };
        self.ids.insert(one.id.clone());
        if verdict.is_none() && !is_for_the_user {
            return;
        }
        let place = real(&one.place);
        // The newest comes first. An older one only counts if it is the reason to wait.
        let is_known = self.unsettled.get(&place).is_some_and(|known| known.verdict.is_some() || verdict.is_none());
        if !is_known {
            self.unsettled.insert(place, Unclear { verdict, install: is_for_the_user.then_some(one) });
        }
    }

    /// Records that cannot be used, and why. Only `scan --explain` tells of them.
    pub fn problems(&self) -> &[String] {
        &self.problems
    }

    pub(crate) fn around<'a>(&'a self, place: &'a Path) -> Around<'a> {
        let has_notes = !self.finished.is_empty() || !self.unsettled.is_empty();
        Around { noted: self, place, real: has_notes.then(|| real(place)) }
    }

    /// The version that MachineCove installed in this folder, if it is still there.
    pub(crate) fn version(&self, place: &Path, game_id: &str) -> Option<String> {
        if self.finished.is_empty() {
            return None;
        }
        let installed = self.finished.get(&real(place)).filter(|one| one.game_id == game_id)?;
        Some(installed.version.clone()).filter(|version| !version.is_empty())
    }

    /// Whether this is a folder like those for unfinished installs, but none that MachineCove knows.
    pub(crate) fn stranger(&self, path: &Path) -> Option<Aside> {
        let name = name_of(path);
        // While another copy is at work, it may have made this one a moment ago.
        if self.is_busy || self.ids.contains(name.strip_prefix(WORK_FOLDER)?) || !path.is_dir() {
            return None;
        }
        let text = "looks like an unfinished install, but no record says so, so it is left alone".into();
        Some(Aside { place: path.into(), title: "Unfinished install".into(), text })
    }
}

impl<'a> Around<'a> {
    /// About the folder itself.
    pub fn itself(&self) -> Note<'a> {
        let Some(real) = &self.real else { return Note::default() };
        Note {
            finished: real.ancestors().find_map(|folder| self.noted.finished.get(folder)).map(|one| one.at),
            unclear: real.ancestors().find_map(|folder| self.noted.unsettled.get(folder)),
        }
    }

    /// About a folder in it. `above` is the note about the folder which that one is in.
    pub fn inside(&self, path: &Path, above: Note<'a>) -> Note<'a> {
        let inside = path.strip_prefix(self.place).ok();
        let Some(real) = self.real.as_ref().zip(inside).map(|(real, inside)| real.join(inside)) else { return above };
        Note {
            finished: self.noted.finished.get(&real).map(|one| one.at).or(above.finished),
            unclear: self.noted.unsettled.get(&real).or(above.unclear),
        }
    }
}

/// The same games folder can be reached in several ways.
fn real(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.into())
}
