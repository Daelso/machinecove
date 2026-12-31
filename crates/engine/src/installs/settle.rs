//! Looking after installs that did not come to their end, and knowing which ones did.
//!
//! What to do follows from the record and from which of its two folders are there. A folder is only ever removed if its
//! name has the ID of a record, and never one with a game's name. A drive that is missing looks as if both folders
//! were gone, so then nothing happens at all.

use super::delete::installer_left;
use super::record::{Record, State};
use super::steps::Installs;
use super::{Step, Watch};
use crate::files::in_words;
use crate::gog::notes_in;
use crate::tree::{Tree, What};
use crate::{Error, Result};
use rustix::io::Errno;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// An install that did not come to its end, or a record that cannot be understood.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unsettled {
    /// For [`Installs::decide`].
    pub id: String,
    /// Empty if the record cannot be understood.
    pub title: String,
    /// The game's final folder, whether it is there or not. The record itself if that cannot be understood.
    pub place: PathBuf,
    pub what: Case,
}

/// What became of an install, as far as its record and its folders tell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Case {
    /// The game never got its place. Settling removes the work folder and the record.
    Unfinished,
    /// The game is there with all its files, only the last note is missing. Settling makes it count.
    Complete,
    /// Nothing of this install is left to look after. Settling removes the record.
    Over,
    /// Files of the game are missing or changed, or there is an unfinished copy too. The user has to decide.
    Interrupted { copy: Option<WorkCopy> },
    /// The user has decided to keep the folder. Its unfinished copy is still there.
    Leftover(WorkCopy),
    /// The game is there and counts, but something stopped the deleting of its installer. The user has to decide about
    /// the rest.
    InstallerLeft(Rest),
    /// The same, but nothing is left of the installer. Settling notes that.
    InstallerGone,
    /// The game's folder is not there, or the folder of an installer. The drive may be missing.
    Missing,
    /// It could not be looked after, for this reason.
    Trouble(String),
    /// The record is damaged or from a newer version. Nothing it might mean is touched.
    Unreadable(String),
}

/// The work folder of an install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkCopy {
    pub place: PathBuf,
    /// The size of the complete game. The copy may have less.
    pub bytes: u64,
}

/// What is left of an installer that was being deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rest {
    pub files: Vec<PathBuf>,
    /// The size of these files.
    pub bytes: u64,
    /// Why they cannot be deleted. `None` if they can.
    pub why_not: Option<String>,
}

/// What the user wants to have done about an interrupted install.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    /// Leaves the final folder as it is, to be judged like any other. For [`Case::Interrupted`].
    KeepFolder,
    /// Removes the unfinished copy. For [`Case::Leftover`].
    RemoveCopy,
    /// Deletes what is left of the installer. For [`Case::InstallerLeft`].
    DeleteInstaller,
    /// Leaves it, and never asks again. For [`Case::InstallerLeft`].
    KeepInstaller,
}

/// A game that MachineCove installed, and that is still there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    pub place: PathBuf,
    /// Changes up to this time belong to the install.
    pub at: SystemTime,
    /// GOG's number for the game.
    pub game_id: String,
    pub version: String,
}

/// Records with what became of them, and those that cannot be understood.
type Cases = (Vec<(Record, Case)>, Vec<Unsettled>);

impl Installs<'_> {
    /// Looks after all installs that did not come to their end, and says what they were like before. Can be called at
    /// any time. Does nothing while another copy of MachineCove is at work.
    pub fn settle(&self, watch: &dyn Watch) -> Result<Vec<Unsettled>> {
        let Some(_lock) = self.lock()? else { return Ok(Vec::new()) };
        self.settle_all(watch)
    }

    /// What [`Self::settle`] would find now. Changes nothing. While [`Self::is_busy`], an install that is going on
    /// looks like an interrupted one.
    pub fn look(&self) -> Result<Vec<Unsettled>> {
        let (cases, unreadable) = self.cases()?;
        Ok(cases.into_iter().map(|(record, case)| unsettled(&record, case)).chain(unreadable).collect())
    }

    /// Only with the lock.
    pub(super) fn settle_all(&self, watch: &dyn Watch) -> Result<Vec<Unsettled>> {
        let (cases, unreadable) = self.cases()?;
        let settled = cases.into_iter().map(|(mut record, case)| {
            let done = self.act(&mut record, &case, watch);
            unsettled(&record, done.map_or_else(|e| Case::Trouble(e.to_string()), |()| case))
        });
        Ok(settled.chain(unreadable).collect())
    }

    /// All records that something is left to do about, the newest first.
    fn cases(&self) -> Result<Cases> {
        let (records, unreadable) = self.records().all()?;
        let (mut cases, mut complete) = (Vec::new(), HashSet::new());
        for record in records.into_iter().filter(|record| !matches!(record.state, State::Finished { .. })) {
            // What is there now came with a newer install, which takes this record away when it is completed.
            if matches!(record.state, State::Placing | State::Clearing { .. }) && complete.contains(&record.place()) {
                continue;
            }
            let case = case(&record).unwrap_or_else(|e| Case::Trouble(e.to_string()));
            if case == Case::Complete {
                complete.insert(record.place());
            }
            cases.push((record, case));
        }
        let unreadable = unreadable.into_iter().map(|one| Unsettled {
            id: one.file.file_stem().unwrap_or_default().to_string_lossy().into_owned(),
            title: String::new(),
            place: one.file,
            what: Case::Unreadable(one.why),
        });
        Ok((cases, unreadable.collect()))
    }

    fn act(&self, record: &mut Record, case: &Case, watch: &dyn Watch) -> Result<()> {
        match case {
            Case::Unfinished => self.remove_copy(record, watch),
            Case::Complete => self.complete(record, &must_open(&record.root)?, watch),
            Case::Over => {
                watch.step(Step::CleaningUp)?;
                self.records().forget(record)
            }
            Case::InstallerGone => self.close(record, watch),
            _ => Ok(()),
        }
    }

    fn remove_copy(&self, record: &Record, watch: &dyn Watch) -> Result<()> {
        remove_work(record, &must_open(&record.root)?, watch)?;
        watch.step(Step::CleaningUp)?;
        self.records().forget(record)
    }

    /// Makes a game count that has its place and all its files. Nothing that goes wrong here may lead to removing it.
    pub(super) fn complete(&self, record: &mut Record, root: &Tree, watch: &dyn Watch) -> Result<()> {
        watch.step(Step::Placing)?;
        // The rename may be recent, and the record must not be ahead of it.
        sync(root)?;
        // Older installs that were to get the same place. What they say is not about this folder.
        let place = record.place();
        for mut old in self.records().all()?.0.into_iter().filter(|old| old.number < record.number) {
            if old.place() != place {
                continue;
            }
            match old.state {
                State::Placing => {
                    watch.step(Step::Placing)?;
                    self.records().forget(&old)?;
                }
                // Its game is gone. The files of its installer may be a new copy, and this game says nothing about them.
                State::Clearing { at } => {
                    watch.step(Step::Placing)?;
                    old.state = State::Finished { at };
                    self.records().write(&old)?;
                }
                State::Working | State::Decided | State::Finished { .. } => {}
            }
        }
        watch.step(Step::Placing)?;
        record.state = State::Finished { at: (self.now)() };
        self.records().write(record)
    }

    /// Notes that nothing is left to do about the installer. The game keeps the time since when it counts.
    pub(super) fn close(&self, record: &mut Record, watch: &dyn Watch) -> Result<()> {
        let at = record.state.since().ok_or_else(settled)?;
        watch.step(Step::CleaningUp)?;
        record.state = State::Finished { at };
        self.records().write(record)
    }

    /// Does what the user wants, if the install is still in the state for it.
    pub fn decide(&self, id: &str, decision: Decision, watch: &dyn Watch) -> Result<()> {
        let _lock = self.must_lock()?;
        let mut record = self.records().find(id)?.ok_or_else(settled)?;
        match (decision, case(&record)?) {
            (Decision::KeepFolder, Case::Interrupted { copy }) => {
                watch.step(Step::CleaningUp)?;
                if copy.is_none() {
                    return self.records().forget(&record);
                }
                record.state = State::Decided;
                self.records().write(&record)
            }
            (Decision::RemoveCopy, Case::Leftover(_)) => self.remove_copy(&record, watch),
            (Decision::DeleteInstaller, Case::InstallerLeft(Rest { why_not: Some(why), .. })) => Err(Error::new(why)),
            (Decision::DeleteInstaller, Case::InstallerLeft(_)) => self.delete_rest(&mut record, watch),
            (Decision::KeepInstaller, Case::InstallerLeft(_))
            // It was removed by hand meanwhile.
            | (Decision::DeleteInstaller | Decision::KeepInstaller, Case::InstallerGone) => {
                self.close(&mut record, watch)
            }
            (_, Case::Missing) => Err(missing(&record.root)),
            _ => Err(settled()),
        }
    }

    /// The games that MachineCove installed and that are still what was installed. A folder that was replaced, moved or
    /// renamed is not among them.
    pub fn finished(&self) -> Result<Vec<Installed>> {
        let (mut all, mut places) = (Vec::new(), HashSet::new());
        for record in self.records().all()?.0 {
            let Some(at) = record.state.since() else { continue };
            let place = record.place();
            if !places.contains(&place) && is_what_was_installed(&record, &place) {
                places.insert(place.clone());
                let game = record.products.into_iter().next();
                let (game_id, version) = game.map(|game| (game.id, game.version)).unwrap_or_default();
                all.push(Installed { place, at, game_id, version });
            }
        }
        Ok(all)
    }
}

fn unsettled(record: &Record, what: Case) -> Unsettled {
    Unsettled { id: record.id.clone(), title: record.title.clone(), place: record.place(), what }
}

pub(super) fn settled() -> Error {
    Error::new("There is nothing to decide about this install.")
}

/// The table of states, for everything but finished installs. Changes nothing.
fn case(record: &Record) -> Result<Case> {
    let Some(root) = open(&record.root)? else { return Ok(Case::Missing) };
    let there = |name: &str| root.stat(name).map_err(|e| trouble(&root, name, &e));
    let work = record.work();
    let taken = || Error::at(&root.path().join(&work), "something else has the name of the unfinished copy");
    let has_work = match there(&work)? {
        Some(entry) if entry.what == What::Folder => true,
        // Not what MachineCove made, so nothing here is certain any more.
        Some(_) => return Err(taken()),
        None => false,
    };
    let copy = || WorkCopy { place: root.path().join(record.work()), bytes: record.bytes() };
    Ok(match (record.state, has_work, there(&record.name)?.is_some()) {
        (State::Finished { .. }, ..) => return Err(settled()),
        // The unfinished copy became the game before anything of the installer was deleted.
        (State::Clearing { .. }, true, _) => return Err(taken()),
        (State::Clearing { .. }, false, true) => installer_left(record, &root)?,
        (State::Working, true, _) | (State::Placing, true, false) => Case::Unfinished,
        (State::Placing, true, true) => Case::Interrupted { copy: Some(copy()) },
        (State::Decided, true, _) => Case::Leftover(copy()),
        (_, false, false) => Case::Missing,
        // A game whose files cannot be looked at is no complete game, or the scan would offer it.
        (State::Placing, false, true) if has_all(record, &root).unwrap_or(false) => Case::Complete,
        (State::Placing, false, true) => Case::Interrupted { copy: None },
        // The folder is not from this install, or the user wants it as it is.
        (State::Working | State::Decided, false, true) => Case::Over,
    })
}

/// Whether the final folder has every listed file with its size.
pub(super) fn has_all(record: &Record, root: &Tree) -> Result<bool> {
    let other_kind = |e: &io::Error| matches!(Errno::from_io_error(e), Some(Errno::NOTDIR | Errno::LOOP));
    let place = match root.below(&record.name) {
        Err(e) if other_kind(&e) => return Ok(false),
        other => other.map_err(|e| trouble(root, &record.name, &e))?,
    };
    for file in &record.files {
        let is_right = match place.stat(&file.path) {
            Ok(there) => there.is_some_and(|there| there.what == What::File && there.size == file.size),
            // A file or a link where a folder was.
            Err(e) if other_kind(&e) => false,
            Err(e) => return Err(trouble(&place, &file.path, &e)),
        };
        if !is_right {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Whether this folder has the same game in the same build as when it was installed.
fn is_what_was_installed(record: &Record, place: &Path) -> bool {
    let Some(game) = record.products.first() else { return false };
    let notes = notes_in(place).into_iter().find(|notes| notes.game_id == game.id);
    match notes {
        Some(notes) => game.has_notes && notes.build == game.build,
        None => !game.has_notes && place.is_dir(),
    }
}

/// Removes the work folder, if it is there. Only for one that this record is about.
pub(super) fn remove_work(record: &Record, root: &Tree, watch: &dyn Watch) -> Result<()> {
    let work = record.work();
    watch.step(Step::CleaningUp)?;
    if root.stat(&work).map_err(|e| trouble(root, &work, &e))?.is_some() {
        // The error names the path already.
        root.remove_all(&work).map_err(|e| Error::at(root.path(), e))?;
    }
    watch.step(Step::CleaningUp)?;
    // Without the record, nobody would remove a work folder that comes back after a power cut.
    sync(root)
}

pub(super) fn sync(tree: &Tree) -> Result<()> {
    tree.sync().map_err(|e| Error::at(tree.path(), in_words(&e)))
}

/// `None` if this folder is not there.
pub(super) fn open(root: &Path) -> Result<Option<Tree>> {
    match Tree::open(root) {
        Ok(tree) => Ok(Some(tree)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(Error::at(root, in_words(&e))),
    }
}

pub(super) fn must_open(root: &Path) -> Result<Tree> {
    open(root)?.ok_or_else(|| missing(root))
}

fn missing(root: &Path) -> Error {
    Error::at(root, "it is not there. Is its drive missing?")
}

pub(super) fn trouble(tree: &Tree, path: &str, e: &io::Error) -> Error {
    Error::at(&tree.path().join(path), in_words(e))
}
