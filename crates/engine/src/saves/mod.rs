//! Backing up and restoring the saves of games. Steam's own files are the business of [`crate::backup`].

pub mod list;
pub mod look;
pub mod restore;
pub mod store;
mod tree;

use crate::control::Playing;
use crate::steam::Steam;
use crate::web::Download;
use crate::{Error, Result, files};
use list::List;
use look::{Haul, Roots, Trees, in_words};
use machinecove_core::saves::{Fit, Kind, Place, Root, fitting, is_safe_path};
use restore::{GivenUp, Job, Restored, Settled};
use serde::{Deserialize, Serialize};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use store::{Backup, Order, Sort, Spot};

/// What is about to happen. Sizes are in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Looking,
    Copying { done: u64, all: u64 },
    Checking { done: u64, all: u64 },
    Unpacking { done: u64, all: u64 },
    Swapping,
    PuttingBack,
    CleaningUp,
}

impl Step {
    /// Whether the user may still change their mind.
    pub fn can_stop(self) -> bool {
        !matches!(self, Self::Swapping | Self::PuttingBack | Self::CleaningUp)
    }
}

/// Hears of every step before it is taken, for the user and for Cancel. An error stops the work right there.
pub trait Watch {
    fn step(&self, step: Step) -> Result<()>;
}

/// Lies in a game's folder while saves are being restored. It never counts as a save, wherever it is.
const WORK_FOLDER: &str = ".machinecove-restore-";

const VERSION: u32 = 1;

/// What MachineCove remembers about saves.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Notes {
    version: u32,
    /// The user's choices, by the game's number in Steam.
    #[serde(default)]
    games: BTreeMap<u32, Chosen>,
    /// Where backups go. `None` is among MachineCove's own files.
    #[serde(default)]
    spot: Option<Spot>,
    /// Every place on another drive that was ever in use.
    #[serde(default)]
    spots: Vec<Spot>,
    #[serde(default)]
    list_declined: bool,
    /// Copies from before a restore that were not there when they should have become the user's own backups.
    #[serde(default)]
    to_keep: BTreeSet<(u32, String)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Chosen {
    places: BTreeSet<Place>,
    /// Those that were shown as well, so that new ones can be told from them.
    seen: BTreeSet<Place>,
}

/// One game, as far as its saves go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subject {
    pub app_id: u32,
    pub title: String,
    /// The game's folder, or its program.
    pub place: PathBuf,
    /// The store game that the user chose for the pictures.
    pub store: Option<u32>,
    pub account: u32,
}

/// What is known about where a game keeps its saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survey {
    pub basis: Basis,
    /// Those that are ticked first.
    pub found: Vec<Found>,
    pub registry: Registry,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Basis {
    /// The user has chosen before.
    Remembered,
    /// The list knows the game under this title, and there are files where it says.
    Listed(String),
    /// The user has to choose.
    Unsure(Doubt),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Doubt {
    NoList,
    NotListed,
    /// More than one game of the list could be meant.
    Several,
    /// The list knows the game, but there are no files where it says.
    NothingThere,
}

/// Whether the game keeps saves in the Windows registry, which cannot be backed up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Registry {
    Nothing,
    Too,
    Only,
}

/// A place that may hold saves, and what is in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub place: Place,
    pub files: usize,
    pub bytes: u64,
    pub newest: Option<SystemTime>,
    pub ticked: bool,
    /// It was not there when the user last chose.
    pub is_new: bool,
    /// Links and the like in it, which are left out.
    pub skipped: Vec<(Root, String)>,
}

impl Found {
    fn new(place: Place, haul: &Haul) -> Self {
        let (files, bytes, newest) = (haul.files.len(), haul.bytes(), haul.newest());
        Self { place, files, bytes, newest, ticked: false, is_new: false, skipped: haul.skipped.clone() }
    }

    /// Unusual enough to ask whether this is the right folder.
    pub fn is_huge(&self) -> bool {
        self.files > 100_000 || self.bytes > 20_000_000_000
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListState {
    NeverAsked,
    Declined,
    There { games: usize, fetched: SystemTime },
    Damaged,
}

/// The backups of a game in all places that were ever in use.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Shelf {
    /// The newest first.
    pub all: Vec<Backup>,
    /// Places that cannot be reached now.
    pub missing: Vec<PathBuf>,
}

/// What restoring a backup would mean.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Comparison {
    /// The files in the places of the backup now.
    pub files: usize,
    pub bytes: u64,
    pub newest: Option<SystemTime>,
    /// Something there now was changed after everything in the backup.
    pub is_newer: bool,
    /// Copies from before earlier restores that go afterwards, because there are enough newer ones.
    pub surplus: Vec<PathBuf>,
    /// Places of the backup that the user has not chosen here, and that the list does not name for this game.
    pub unfamiliar: Vec<Place>,
}

/// Why something could not be done.
#[derive(Debug)]
pub enum Trouble {
    /// The drive for backups is not there. The user may want to use the machine's own drive this once.
    DriveMissing(PathBuf),
    Other(Error),
}

impl From<Error> for Trouble {
    fn from(e: Error) -> Self {
        Self::Other(e)
    }
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DriveMissing(path) => write!(f, "The drive for save backups is not there: {}", path.display()),
            Self::Other(e) => e.fmt(f),
        }
    }
}

type Tried<T> = std::result::Result<T, Trouble>;

/// All that can be done with saves, for the window.
pub struct Saves<'a> {
    /// MachineCove's own files.
    pub data: &'a Path,
    /// Where cards and other drives appear.
    pub media: &'a Path,
    pub steam: &'a Steam,
    pub playing: &'a dyn Fn(u32) -> Playing,
    pub free: &'a dyn Fn(&Path) -> Result<u64>,
    pub now: SystemTime,
}

/// Stops a backup if the game was started while its files were copied.
struct StillClosed<'a> {
    playing: &'a dyn Fn() -> Playing,
    was_asked: Cell<bool>,
    watch: &'a dyn Watch,
}

impl Watch for StillClosed<'_> {
    fn step(&self, step: Step) -> Result<()> {
        if matches!(step, Step::Checking { .. }) && !self.was_asked.replace(true) {
            must_be_closed((self.playing)())?;
        }
        self.watch.step(step)
    }
}

fn must_be_closed(playing: Playing) -> Result<()> {
    match playing {
        Playing::No => Ok(()),
        Playing::Yes => Err(Error::new("This game is running. Close it and try again.")),
        Playing::Unknown => {
            Err(Error::new("A game is running, and it may be this one. Close all games and try again."))
        }
    }
}

impl Saves<'_> {
    fn notes_file(&self) -> PathBuf {
        self.data.join("saves.json")
    }

    fn journals(&self) -> PathBuf {
        self.data.join("restores")
    }

    fn notes(&self) -> Result<Notes> {
        let path = self.notes_file();
        let Some(bytes) = files::read(&path)? else { return Ok(Notes { version: VERSION, ..Notes::default() }) };
        let notes: Notes = serde_json::from_slice(&bytes)
            .map_err(|_| Error::at(&path, "MachineCove's notes on save backups are damaged"))?;
        if notes.version > VERSION {
            return Err(Error::at(&path, "written by a newer version of MachineCove"));
        }
        Ok(notes)
    }

    fn change(&self, change: impl FnOnce(&mut Notes)) -> Result<()> {
        let mut notes = self.notes()?;
        change(&mut notes);
        let bytes = serde_json::to_vec_pretty(&notes).map_err(|e| Error::new(e.to_string()))?;
        files::replace(&self.notes_file(), &bytes)
    }

    /// Held for as long as the result lives, also against other copies of MachineCove. The system lets go of it if
    /// the program ends.
    fn lock(&self) -> Result<File> {
        let path = self.data.join("saves.lock");
        let failed = |e: std::io::Error| Error::at(&path, in_words(&e));
        std::fs::create_dir_all(self.data).map_err(failed)?;
        let file = File::options().create(true).truncate(false).write(true).open(&path).map_err(failed)?;
        match file.try_lock() {
            Ok(()) => Ok(file),
            Err(TryLockError::WouldBlock) => {
                Err(Error::new("MachineCove is already busy with saves in another window."))
            }
            Err(TryLockError::Error(e)) => Err(failed(e)),
        }
    }

    fn roots(&self, game: &Subject) -> Roots {
        Roots::find(self.steam, game.app_id, &game.place)
    }

    /// Looks for saves, also in places that the user added. Changes nothing.
    pub fn survey(&self, game: &Subject, added: &[Place], watch: &dyn Watch) -> Result<Survey> {
        let trees = self.roots(game).open()?;
        // Without a list that can be read, the user can still choose.
        let list = List::load(self.data).ok().flatten();
        let fit = list.as_ref().map(|l| fitting(&l.games, &game.title, game.store));
        let entry = match fit {
            Some(Fit::One(entry)) => Some(entry),
            _ => None,
        };
        let remembered = self.notes()?.games.remove(&game.app_id).filter(|c| !c.places.is_empty());

        let look = |place: &Place| -> Result<(Found, Haul)> {
            let haul = trees.collect(std::slice::from_ref(place), watch)?;
            Ok((Found::new(place.clone(), &haul), haul))
        };
        let mut found: Vec<Found> = Vec::new();
        for place in remembered.iter().flat_map(|c| &c.places) {
            found.push(Found { ticked: true, ..look(place)?.0 });
        }
        for place in added {
            if !found.iter().any(|f| f.place == *place) {
                found.push(Found { ticked: true, ..look(place)?.0 });
            }
        }
        for place in entry.iter().flat_map(|e| &e.places) {
            if !found.iter().any(|f| f.place == *place) {
                found.push(look(place)?.0);
            }
        }
        let is_listed = |f: &Found| entry.is_some_and(|e| e.places.contains(&f.place));
        let has_listed = found.iter().any(|f| is_listed(f) && f.files > 0);
        // An empty place of the list says nothing, but one that the user chose has to be seen to be empty.
        found.retain(|f| f.files > 0 || f.ticked);
        let basis = match (&remembered, fit) {
            (Some(_), _) => Basis::Remembered,
            (None, Some(Fit::One(entry))) if has_listed => {
                found.iter_mut().for_each(|f| f.ticked = true);
                Basis::Listed(entry.title.clone())
            }
            (None, None) => Basis::Unsure(Doubt::NoList),
            (None, Some(Fit::One(_))) => Basis::Unsure(Doubt::NothingThere),
            (None, Some(Fit::Several)) => Basis::Unsure(Doubt::Several),
            (None, Some(Fit::None)) => Basis::Unsure(Doubt::NotListed),
        };
        let shown: Vec<Place> = found.iter().map(|f| f.place.clone()).collect();
        for place in trees.candidates(watch)? {
            let (one, haul) = look(&place)?;
            let adds = |i: &look::Item| !shown.iter().any(|p| p.root == i.root && p.covers(&i.path));
            if haul.files.iter().any(adds) {
                found.push(one);
            }
        }
        if let Some(chosen) = &remembered {
            for f in &mut found {
                f.is_new = !chosen.places.contains(&f.place) && !chosen.seen.contains(&f.place);
            }
        }
        let registry = match entry {
            Some(e) if e.registry && e.places.is_empty() => Registry::Only,
            Some(e) if e.registry => Registry::Too,
            _ => Registry::Nothing,
        };
        Ok(Survey { basis, found, registry })
    }

    /// What is in a folder that the user chose.
    pub fn measure(&self, game: &Subject, place: &Place, watch: &dyn Watch) -> Result<Found> {
        let haul = self.roots(game).open()?.collect(std::slice::from_ref(place), watch)?;
        Ok(Found { ticked: true, ..Found::new(place.clone(), &haul) })
    }

    /// The folders in a folder of the game, for the user to choose from.
    pub fn folders(&self, game: &Subject, root: Root, path: &str) -> Result<Vec<String>> {
        if !path.is_empty() && !is_safe_path(path) {
            return Err(Error::new("This folder cannot be used."));
        }
        let trees = self.roots(game).open()?;
        let mut all = trees.folders(root, path)?;
        // Nobody keeps saves there, and no backup may hold it.
        all.retain(|name| root == Root::Game || !path.is_empty() || !name.eq_ignore_ascii_case("windows"));
        Ok(all)
    }

    /// Which of the game's two folders exist.
    pub fn has(&self, game: &Subject, root: Root) -> bool {
        self.roots(game).path(root).is_some()
    }

    /// Where backups go.
    pub fn spot(&self) -> Result<Spot> {
        let own = || Spot::own(self.data);
        Ok(self.notes()?.spot.map_or_else(own, |s| s.found_again(self.media).unwrap_or(s)))
    }

    fn spot_or(&self, here_this_once: bool) -> Tried<Spot> {
        let spot = if here_this_once { Spot::own(self.data) } else { self.spot()? };
        if spot.is_there() { Ok(spot) } else { Err(Trouble::DriveMissing(spot.path().to_path_buf())) }
    }

    pub fn choose_spot(&self, folder: &Path) -> Result<()> {
        let _lock = self.lock()?;
        // Before anything is written to the drive.
        self.notes()?;
        let spot = Spot::choose(folder)?;
        self.change(|notes| {
            notes.spots.retain(|s| !s.is_same(&spot));
            notes.spots.push(spot.clone());
            notes.spot = Some(spot);
        })
    }

    pub fn use_own_spot(&self) -> Result<()> {
        let _lock = self.lock()?;
        self.change(|notes| notes.spot = None)
    }

    pub fn list_state(&self) -> Result<ListState> {
        Ok(match List::load(self.data) {
            Ok(Some(list)) => ListState::There { games: list.games.len(), fetched: list.time() },
            Err(_) => ListState::Damaged,
            Ok(None) if self.notes()?.list_declined => ListState::Declined,
            Ok(None) => ListState::NeverAsked,
        })
    }

    /// Only after the user said yes to this download.
    pub fn fetch_list(&self, web: &dyn Download) -> Result<()> {
        list::fetch(web, self.data, self.now).map(drop)
    }

    pub fn decline_list(&self) -> Result<()> {
        let _lock = self.lock()?;
        self.change(|notes| notes.list_declined = true)
    }

    /// Deletes the list. The user is not asked about it again.
    pub fn forget_list(&self) -> Result<()> {
        list::forget(self.data)?;
        self.decline_list()
    }

    pub fn back_up(&self, game: &Subject, places: &[Place], here_this_once: bool, watch: &dyn Watch) -> Tried<Backup> {
        let _lock = self.lock()?;
        if places.is_empty() {
            return Err(Error::new("Choose at least one folder first.").into());
        }
        // Before the work, so that it is not done for nothing.
        self.notes()?;
        self.settle_first(game, watch)?;
        let playing = || (self.playing)(game.app_id);
        must_be_closed(playing())?;
        let spot = self.spot_or(here_this_once)?;
        let roots = self.roots(game);
        if let Some(gone) = places.iter().find(|p| roots.path(p.root).is_none()) {
            let what = match gone.root {
                Root::Proton => "The game's Proton data",
                Root::Game => "The game's own folder",
            };
            return Err(Error::new(format!("{what} is not there, so a part of the saves is missing.")).into());
        }
        let trees = roots.open()?;
        let haul = trees.collect(places, watch)?;
        if haul.files.is_empty() {
            return Err(Error::new("There are no files in the folders you chose, so no backup was made.").into());
        }
        let order = Order {
            trees: &trees,
            haul: &haul,
            places,
            app_id: game.app_id,
            title: &game.title,
            account: game.account,
            sort: Sort::Own,
            now: self.now,
            free: self.free,
        };
        let backup = store::make(&spot, &order, &StillClosed { playing: &playing, was_asked: Cell::default(), watch })?;
        // The backup is made, whatever becomes of this. At worst, the user has to choose again next time.
        let _ = self.remember(game, places, &trees);
        Ok(backup)
    }

    fn remember(&self, game: &Subject, places: &[Place], trees: &Trees) -> Result<()> {
        struct Quiet;
        impl Watch for Quiet {
            fn step(&self, _: Step) -> Result<()> {
                Ok(())
            }
        }
        // If this fails, some folders are called new next time, which does no harm.
        let mut seen: BTreeSet<Place> = trees.candidates(&Quiet).unwrap_or_default().into_iter().collect();
        if let Ok(Some(list)) = List::load(self.data)
            && let Fit::One(entry) = fitting(&list.games, &game.title, game.store)
        {
            seen.extend(entry.places.iter().cloned());
        }
        let places = places.iter().cloned().collect();
        self.change(|notes| drop(notes.games.insert(game.app_id, Chosen { places, seen })))
    }

    pub fn backups(&self, app_id: u32) -> Result<Shelf> {
        let mut shelf = Shelf { all: Spot::own(self.data).list(app_id)?, missing: Vec::new() };
        for spot in self.notes()?.spots {
            match spot.found_again(self.media).map(|s| s.list(app_id)) {
                Some(Ok(more)) => shelf.all.extend(more),
                _ => shelf.missing.push(spot.path().to_path_buf()),
            }
        }
        shelf.all.sort_by_key(|b| std::cmp::Reverse(store::age_key(&b.file)));
        Ok(shelf)
    }

    /// What restoring this backup would change. Changes nothing itself.
    pub fn compare(&self, game: &Subject, backup: &Backup, watch: &dyn Watch) -> Result<Comparison> {
        let details = backup.details.as_ref().ok_or_else(|| Error::at(&backup.file, "this backup cannot be read"))?;
        let haul = self.roots(game).open()?.collect(&details.places, watch)?;
        let mut familiar = self.notes()?.games.remove(&game.app_id).unwrap_or_default().places;
        if let Ok(Some(list)) = List::load(self.data)
            && let Fit::One(entry) = fitting(&list.games, &game.title, game.store)
        {
            familiar.extend(entry.places.iter().cloned());
        }
        // If the chosen drive is missing, the copy can only go to this machine's own.
        let spot = Some(self.spot()?).filter(Spot::is_there).unwrap_or_else(|| Spot::own(self.data));
        Ok(Comparison {
            files: haul.files.len(),
            bytes: haul.bytes(),
            newest: haul.newest(),
            is_newer: haul.newest() > details.newest(),
            surplus: if haul.files.is_empty() {
                Vec::new()
            } else {
                spot.surplus(game.app_id, 1)?.into_iter().filter(|f| *f != backup.file).collect()
            },
            unfamiliar: details.places.iter().filter(|p| !familiar.contains(p)).cloned().collect(),
        })
    }

    /// `agreed` are the places of the backup, and `seen` is what is there now, both as the user was shown them.
    pub fn restore(
        &self,
        game: &Subject,
        backup: &Backup,
        agreed: &[Place],
        seen: &Comparison,
        here_this_once: bool,
        watch: &dyn Watch,
    ) -> Tried<Restored> {
        let _lock = self.lock()?;
        let notes = self.notes()?;
        self.settle_first(game, watch)?;
        let spot = self.spot_or(here_this_once)?;
        let roots = self.roots(game);
        let there = roots.open()?.collect(agreed, watch)?;
        if (there.files.len(), there.bytes(), there.newest()) != (seen.files, seen.bytes, seen.newest) {
            return Err(Error::new("The saves changed since you looked at them. Look again, and then decide.").into());
        }
        let done = self.with_job(game, &roots, &spot, agreed, |job| restore::restore(job, &backup.file, watch))?;
        if !notes.games.contains_key(&game.app_id) {
            // The saves are in place, whatever becomes of this.
            let _ = roots.open().and_then(|trees| self.remember(game, agreed, &trees));
        }
        Ok(done)
    }

    fn with_job<T>(
        &self,
        game: &Subject,
        roots: &Roots,
        spot: &Spot,
        agreed: &[Place],
        f: impl FnOnce(&Job) -> T,
    ) -> T {
        f(&Job {
            roots,
            app_id: game.app_id,
            title: &game.title,
            account: game.account,
            spot,
            own_spot: &Spot::own(self.data),
            spots: &self
                .notes()
                .unwrap_or_default()
                .spots
                .iter()
                .filter_map(|s| s.found_again(self.media))
                .collect::<Vec<_>>(),
            journals: &self.journals(),
            agreed,
            playing: &|| (self.playing)(game.app_id),
            free: self.free,
            now: self.now,
        })
    }

    /// Games with a restore that did not come to its end. The title may be empty.
    pub fn unfinished(&self) -> Result<Vec<(u32, String)>> {
        Ok(restore::open_ones(&self.journals())?.into_iter().map(|(id, title, _)| (id, title)).collect())
    }

    fn settle(&self, game: &Subject, watch: &dyn Watch) -> Result<Settled> {
        self.keep_late()?;
        self.with_job(game, &self.roots(game), &self.spot()?, &[], |job| restore::settle(job, watch))
    }

    /// Leaves the unfinished restore of this game as it is. No save is changed. If the copy from before the restore is
    /// not there, nothing happens unless the user wants to go on `without_copy`.
    pub fn give_up(&self, app_id: u32, without_copy: bool) -> Result<GivenUp> {
        let _lock = self.lock()?;
        // They say which drives there are.
        self.notes()?;
        let remember = |file: &Path| {
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            self.change(|notes| notes.to_keep.extend([(app_id, name)]))
        };
        let remember: Option<restore::Remember> = if without_copy { Some(&remember) } else { None };
        let (game, roots) = (unknown(app_id, String::new()), Roots { proton: None, game: None });
        self.with_job(&game, &roots, &Spot::own(self.data), &[], |job| restore::give_up(job, remember))
    }

    /// Makes copies the user's own that were not there when that was due. Before anything that could drop them.
    fn keep_late(&self) -> Result<()> {
        let notes = self.notes()?;
        if notes.to_keep.is_empty() {
            return Ok(());
        }
        let mut spots: Vec<Spot> = notes.spots.iter().filter_map(|s| s.found_again(self.media)).collect();
        spots.push(Spot::own(self.data));
        for (app_id, name) in &notes.to_keep {
            if let Some(file) = spots.iter().find_map(|s| s.find(*app_id, name.as_ref())) {
                restore::make_own(file)?;
                self.change(|notes| notes.to_keep.retain(|(id, n)| (id, n) != (app_id, name)))?;
            }
        }
        Ok(())
    }

    /// Whether the notes are there and make no sense. Those of a newer version do.
    pub fn has_damaged_notes(&self) -> bool {
        let bytes = files::read(&self.notes_file()).ok().flatten();
        let is_newer = |b: &[u8]| {
            let notes = serde_json::from_slice::<serde_json::Value>(b).unwrap_or_default();
            notes.get("version").and_then(serde_json::Value::as_u64).is_some_and(|v| v > VERSION.into())
        };
        bytes.is_some_and(|b| serde_json::from_slice::<Notes>(&b).is_err() && !is_newer(&b))
    }

    /// Puts damaged notes aside. The backups stay. Those on another drive are found again once it is chosen.
    pub fn start_new_notes(&self) -> Result<()> {
        let _lock = self.lock()?;
        let (old, aside) =
            (self.notes_file(), self.data.join(format!("saves-damaged-{}.json", store::seconds(self.now))));
        if !self.has_damaged_notes() {
            return Ok(());
        }
        std::fs::rename(&old, &aside).map_err(|e| Error::at(&old, in_words(&e)))
    }

    fn settle_first(&self, game: &Subject, watch: &dyn Watch) -> Result<()> {
        match self.settle(game, watch)? {
            Settled::Nothing | Settled::Finished { .. } => Ok(()),
            // The user decided by what was there before.
            Settled::PutBack { .. } => Err(Error::new(
                "An earlier restore was interrupted. The saves from before it are back in place now. Look at them, \
                 and try again.",
            )),
            Settled::Waiting(why) => Err(Error::new(format!("An earlier restore has to be finished first. {why}"))),
        }
    }

    /// Looks after every restore that did not come to its end. `find` gives what is known about a game.
    pub fn settle_all(
        &self,
        find: &dyn Fn(u32) -> Option<Subject>,
        watch: &dyn Watch,
    ) -> Result<Vec<(String, Result<Settled>)>> {
        let open = self.unfinished()?;
        if open.is_empty() {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        let settle = |(app_id, title): (u32, String)| {
            let game = find(app_id).unwrap_or_else(|| unknown(app_id, title.clone()));
            let title = if title.is_empty() { game.title.clone() } else { title };
            (title, self.settle(&game, watch))
        };
        Ok(open.into_iter().map(settle).collect())
    }

    /// Fails unless this is a backup of this game that nothing depends on.
    fn must_be_free(&self, app_id: u32, backup: &Backup) -> Result<()> {
        let open = restore::open_ones(&self.journals())?;
        if open.iter().any(|(id, _, needed)| *id == app_id || needed.contains(&backup.file)) {
            return Err(Error::new("A restore of this game is not finished yet, and it may need this backup."));
        }
        if !self.backups(app_id)?.all.iter().any(|b| b.file == backup.file) {
            return Err(Error::at(&backup.file, "this backup is not there any more"));
        }
        Ok(())
    }

    /// Makes a copy from before a restore one of the user's own backups.
    pub fn keep(&self, app_id: u32, backup: &Backup) -> Result<Backup> {
        let _lock = self.lock()?;
        self.must_be_free(app_id, backup)?;
        store::keep(backup)
    }

    pub fn delete(&self, app_id: u32, backup: &Backup) -> Result<()> {
        let _lock = self.lock()?;
        self.must_be_free(app_id, backup)?;
        store::delete(backup)
    }
}

/// A game that MachineCove does not have in its list any more.
fn unknown(app_id: u32, title: String) -> Subject {
    Subject { app_id, title, place: PathBuf::new(), store: None, account: 0 }
}

/// A place for everything below a folder that the user chose.
pub fn chosen_folder(root: Root, path: &str) -> Place {
    Place { root, path: path.to_string(), kind: Kind::Folder }
}
