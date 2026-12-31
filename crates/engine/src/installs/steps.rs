//! Installing a game in one step or not at all.
//!
//! Everything is unpacked into a work folder, whose name has the ID of a record. Once it is complete and on the drive,
//! it gets the game's name in a single rename. Each record is on the disk before the step it describes, so whatever
//! stops this, [`Installs::settle`] can tell what there is and what it may remove.
//!
//! Nothing here may depend on code that runs when something is dropped: when the power goes, no code runs.

use super::delete::{Outcome, keep, read_back};
use super::read::{Contents, Item, Setup};
use super::record::{FORMAT, Product, Record, Records, State};
use super::settle::{must_open, remove_work, sync, trouble};
use super::unpack::{Kept, OpenInstaller, Progress, unpack};
use super::{Step, Watch};
use crate::files::in_words;
use crate::gog::notes_in;
use crate::saves::store::random_id;
use crate::scan::{Found, judge};
use crate::size::{largest_file, must_be_free};
use crate::tree::{Tree, What};
use crate::{Error, Result, lock};
use machinecove_core::gog::{GameFile, Notes, Wants, arrange, folder_name, shown};
use rustix::fs::Access;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Left free on the drive.
const SPARE: u64 = 1_000_000_000;
/// How many names are tried for a folder.
const MOST_NAMES: u32 = 1_000;

/// All that can be done with installs, for the window.
pub struct Installs<'a> {
    /// MachineCove's own files.
    pub data: &'a Path,
    /// The games folders, to find a game that is installed already.
    pub folders: &'a [PathBuf],
    pub free: &'a dyn Fn(&Path) -> Result<u64>,
    pub now: &'a dyn Fn() -> SystemTime,
}

/// What to install, and where.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    /// The game first, then its DLC.
    pub setups: Vec<Setup>,
    /// The games folder that gets the new folder.
    pub root: PathBuf,
    pub wants: Wants,
    /// Only once the game was read back from the drive and counts, and only if its program was found.
    pub delete_installers: bool,
}

/// Where a game would go, and whether there is room for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outlook {
    /// The new folder.
    pub place: PathBuf,
    /// The size of all files.
    pub bytes: u64,
    /// What has to be free on the drive, with something to spare.
    pub needed: u64,
    pub free: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    pub place: PathBuf,
    pub title: String,
    /// `None` if it has to be chosen.
    pub exe: Option<PathBuf>,
    /// Installer files that were deleted.
    pub deleted: Vec<PathBuf>,
    /// Those that should have been deleted, and why they were not.
    pub kept: Vec<(PathBuf, String)>,
}

impl Outlook {
    pub fn must_fit(&self) -> Result<()> {
        must_be_free(self.place.parent().unwrap_or(&self.place), self.needed, self.free)
    }
}

/// An order that can be carried out.
struct Job<'a> {
    order: &'a Order,
    /// Open to the end, so that they stay the files that were looked at.
    installers: Vec<OpenInstaller>,
    /// For each installer, without what one before it brings already.
    contents: Vec<Contents>,
    root: Tree,
    bytes: u64,
}

impl Job<'_> {
    fn files(&self) -> usize {
        self.contents.iter().map(|contents| contents.files.len()).sum()
    }
}

/// Where the rename left the game.
enum Misplaced {
    /// It is still in the work folder.
    Before(Error),
    /// It may have its final name.
    Unclear(Error),
}

impl Installs<'_> {
    pub(super) fn records(&self) -> Records<'_> {
        Records { data: self.data }
    }

    /// Held for as long as the result lives. `None` if another copy of MachineCove holds it.
    pub(super) fn lock(&self) -> Result<Option<File>> {
        lock::take(&self.data.join("installs.lock"))
    }

    /// Another copy that only looks, with [`Self::is_busy`], holds the lock for an instant. So this tries for a moment.
    pub(super) fn must_lock(&self) -> Result<File> {
        for _ in 0..10 {
            if let Some(lock) = self.lock()? {
                return Ok(lock);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(Error::new("MachineCove is already installing or clearing up in another window."))
    }

    /// Whether another copy of MachineCove is installing or clearing up.
    pub fn is_busy(&self) -> bool {
        matches!(self.lock(), Ok(None))
    }

    /// The name, the size and the free space, for the page before installing. An error if this folder cannot be used
    /// at all. Whether there is room is for [`Outlook::must_fit`] to say.
    pub fn outlook(&self, order: &Order) -> Result<Outlook> {
        self.outlook_for(order, &contents(order)?, &must_open(&absolute(&order.root)?)?)
    }

    fn outlook_for(&self, order: &Order, contents: &[Contents], root: &Tree) -> Result<Outlook> {
        let failed = |e: rustix::io::Errno| Error::at(root.path(), in_words(&e.into()));
        rustix::fs::access(root.path(), Access::WRITE_OK | Access::EXEC_OK).map_err(failed)?;
        let sizes = || contents.iter().flat_map(|c| &c.files);
        let kind = rustix::fs::statfs(root.path()).map_err(failed)?.f_type as u64;
        if let Some(largest) = largest_file(kind)
            && let Some(file) = sizes().find(|file| file.size > largest)
        {
            let why = format!("this drive cannot hold a file as large as \"{}\"", shown(&file.path));
            return Err(Error::at(root.path(), why));
        }
        // Every file and folder takes whole blocks.
        let block = rustix::fs::statvfs(root.path()).map_err(failed)?.f_frsize.max(1);
        let blocks = sizes().fold(folders(contents).len() as u64 + 1, |sum, file| sum + file.size.div_ceil(block));
        Ok(Outlook {
            place: root.path().join(free_name(root, &mut names(order))?),
            bytes: sizes().map(|file| file.size).sum(),
            needed: blocks.saturating_mul(block).saturating_add(SPARE),
            free: (self.free)(root.path())?,
        })
    }

    /// Installs a game with its DLC. After an error there is no new folder with the game's name, unless the error says
    /// so, and the installer is still there. If only deleting the installer failed, that is no error: see
    /// [`Done::kept`].
    pub fn install(&self, order: &Order, watch: &dyn Watch) -> Result<Done> {
        let _lock = self.must_lock()?;
        let (job, mut record) = self.check(order, watch).map_err(|e| nothing(&e))?;
        if let Err(e) = self.begin(&job, &record, watch) {
            // There is no work folder of ours, and without one a record that stays does nothing.
            let _ = watch.step(Step::CleaningUp).and_then(|()| self.records().forget(&record));
            return Err(nothing(&e));
        }
        let found = match self.fill(&job, &mut record, watch) {
            Ok(found) => found,
            Err(e) => return Err(self.undo(&mut record, &job.root, &e, watch)),
        };
        match self.place(&job, &mut record, watch) {
            Ok(()) => {}
            Err(Misplaced::Before(e)) => return Err(self.undo(&mut record, &job.root, &e, watch)),
            Err(Misplaced::Unclear(e)) => return Err(unclear(&record, &e)),
        }
        self.complete(&mut record, &job.root, watch).map_err(|e| unclear(&record, &e))?;

        let work = job.root.path().join(record.work());
        let place = record.place();
        let exe = found.exe.and_then(|exe| Some(place.join(exe.strip_prefix(&work).ok()?)));
        let Outcome { deleted, kept } = match &exe {
            _ if !order.delete_installers => Outcome::default(),
            Some(_) => self.delete_installers(&job.installers, &mut record, &job.root, watch),
            None => {
                keep(&job.installers, "The program of the game was not found, so the installer may still be needed")
            }
        };
        Ok(Done { place, title: found.title.text, exe, deleted, kept })
    }

    /// Everything that can be known before something is written.
    fn check<'a>(&self, order: &'a Order, watch: &dyn Watch) -> Result<(Job<'a>, Record)> {
        watch.step(Step::Checking)?;
        // What cannot be looked after now does not keep this game from being installed.
        self.settle_all(watch)?;
        watch.step(Step::Checking)?;
        let installers = order.setups.iter().map(OpenInstaller::open).collect::<Result<_>>()?;
        let contents = contents(order)?;
        let known: Vec<Notes> = order.setups.iter().filter_map(|setup| setup.notes.clone()).collect();
        must_belong_together(order, &known)?;
        self.must_be_new(order, &known)?;
        let root = must_open(&absolute(&order.root)?)?;
        let outlook = self.outlook_for(order, &contents, &root)?;
        outlook.must_fit()?;

        let id = random_id().map_err(|e| Error::new(e.to_string()))?;
        let number = self.records().all()?.0.first().map_or(1, |newest| newest.number.saturating_add(1));
        let name = outlook.place.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let record = Record {
            format: FORMAT,
            id,
            number,
            state: State::Working,
            root: root.path().into(),
            name,
            title: order.setups.first().map(|game| game.title.clone()).unwrap_or_default(),
            language: order.wants.language.clone(),
            products: order.setups.iter().map(|setup| product(setup, &known)).collect(),
            installers: order.setups.iter().flat_map(|setup| setup.stamp.clone()).collect(),
            files: Vec::new(),
        };
        Ok((Job { order, installers, contents, root, bytes: outlook.bytes }, record))
    }

    /// Writes the record and makes the work folder. After an error, there is no work folder of ours.
    fn begin(&self, job: &Job, record: &Record, watch: &dyn Watch) -> Result<()> {
        let step = Step::Unpacking { done: 0, all: job.bytes, file: 0, files: job.files() };
        watch.step(step)?;
        self.records().write(record)?;
        watch.step(step)?;
        let work = record.work();
        match job.root.create_folder(&work) {
            Ok(true) => Ok(()),
            Ok(false) => Err(Error::at(&job.root.path().join(work), "something else has this name already")),
            Err(e) => Err(trouble(&job.root, &work, &e)),
        }
    }

    /// Unpacks everything into the work folder, and looks at what is there.
    fn fill(&self, job: &Job, record: &mut Record, watch: &dyn Watch) -> Result<Found> {
        let name = record.work();
        let work = job.root.below(&name).map_err(|e| trouble(&job.root, &name, &e))?;
        for (installer, contents) in job.installers.iter().zip(&job.contents) {
            let (done, file) = (record.bytes(), record.files.len());
            let progress = Progress { done, all: job.bytes, file, files: job.files() };
            record.files.extend(unpack(installer, contents, &work, progress, watch)?);
        }
        let found = judge(work.path(), &record.title);
        // GOG's notes may only be known now.
        must_belong_together(job.order, &found.gog)?;
        self.must_be_new(job.order, &found.gog)?;
        record.products = job.order.setups.iter().map(|setup| product(setup, &found.gog)).collect();

        watch.step(Step::Writing)?;
        sync(&work)?;
        if job.order.delete_installers {
            read_back(&work, &record.files, watch)?;
        }
        watch.step(Step::Writing)?;
        must_be_as_unpacked(&work, &record.files, folders(&job.contents))?;
        Ok(found)
    }

    /// Gives the work folder the name of the game, or the next free one.
    fn place(&self, job: &Job, record: &mut Record, watch: &dyn Watch) -> std::result::Result<(), Misplaced> {
        let (root, work, shown) = (&job.root, record.work(), record.name.clone());
        let mut names = names(job.order).skip_while(|name| *name != shown);
        record.state = State::Placing;
        loop {
            record.name = free_name(root, &mut names).map_err(Misplaced::Before)?;
            watch.step(Step::Placing).map_err(Misplaced::Before)?;
            self.records().write(record).map_err(Misplaced::Before)?;
            watch.step(Step::Placing).map_err(Misplaced::Before)?;
            match root.move_folder(&work, &record.name) {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => {
                    let is_unmoved = matches!(root.stat(&work), Ok(Some(there)) if there.what == What::Folder)
                        && matches!(root.stat(&record.name), Ok(None));
                    let e = trouble(root, &record.name, &e);
                    return Err(if is_unmoved { Misplaced::Before(e) } else { Misplaced::Unclear(e) });
                }
            }
        }
    }

    /// Removes the work folder and the record. Only while the game is certainly not in its place. Gives back what to
    /// tell the user.
    fn undo(&self, record: &mut Record, root: &Tree, why: &Error, watch: &dyn Watch) -> Error {
        let noted = if record.state == State::Placing {
            // Whatever has the final name now is not from here, and nobody should think so if this is interrupted.
            record.state = State::Working;
            watch.step(Step::CleaningUp).and_then(|()| self.records().write(record))
        } else {
            Ok(())
        };
        match noted.and_then(|()| remove_work(record, root, watch)) {
            Ok(()) => {
                // Without its folder, a record that stays does nothing.
                let _ = watch.step(Step::CleaningUp).and_then(|()| self.records().forget(record));
                nothing(why)
            }
            Err(e) => Error::new(format!(
                "{} The game was not installed, but its unfinished copy is still in {}. MachineCove tries to remove it \
                 when it opens again. {e}",
                sentence(why),
                root.path().join(record.work()).display()
            )),
        }
    }

    /// Fails if the game is installed already, in this version or another one.
    fn must_be_new(&self, order: &Order, notes: &[Notes]) -> Result<()> {
        let Some(game) = order.setups.first() else { return Ok(()) };
        let mut wanted: Vec<(&str, Option<&str>)> =
            notes.iter().filter(|n| !n.is_addon()).map(|n| (n.game_id.as_str(), n.build.as_deref())).collect();
        if !wanted.iter().any(|(id, _)| *id == game.id) {
            wanted.push((&game.id, game.build.as_deref()));
        }
        // They are not complete, so they do not count.
        let interrupted = self.records().all()?.0.into_iter().filter(|record| record.state == State::Placing);
        let interrupted: HashSet<PathBuf> = interrupted.map(|record| record.place()).collect();
        let roots = self.folders.iter().chain([&order.root]);
        let tops: Vec<PathBuf> = roots.flat_map(|root| folders_in(root)).collect();
        // A folder may also hold several games.
        let inner = tops.iter().flat_map(|top| folders_in(top));
        for place in tops.iter().cloned().chain(inner).filter(|place| !interrupted.contains(place)) {
            for there in notes_in(&place) {
                let Some((_, build)) = wanted.iter().find(|(id, _)| *id == there.game_id) else { continue };
                let is_other = build.zip(there.build.as_deref()).is_some_and(|(new, old)| new != old);
                let (title, place) = (&game.title, place.display());
                return Err(Error::new(if is_other {
                    format!("Another version of {title} is installed: {place}")
                } else {
                    format!("{title} is installed already: {place}")
                }));
            }
        }
        Ok(())
    }
}

fn absolute(root: &Path) -> Result<PathBuf> {
    std::path::absolute(root).map_err(|e| Error::at(root, in_words(&e)))
}

/// The folders in this one that are not hidden, as the work folders are.
fn folders_in(folder: &Path) -> Vec<PathBuf> {
    let all = fs::read_dir(folder).into_iter().flatten().flatten();
    all.filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .collect()
}

/// Fails for a DLC without its game, and for things that have nothing to do with each other.
fn must_belong_together(order: &Order, notes: &[Notes]) -> Result<()> {
    let Some((game, addons)) = order.setups.split_first() else { return Ok(()) };
    let of = |id: &str| notes.iter().find(|n| n.game_id == id);
    let is_game = |id: &str| id == game.id || of(id).is_some_and(|n| !n.is_addon());
    let is_alone = !notes.iter().any(|n| !n.is_addon()) && notes.iter().any(|n| !is_game(&n.root_id));
    if is_alone || of(&game.id).is_some_and(Notes::is_addon) {
        return Err(Error::new(format!("\"{}\" adds to another game. MachineCove cannot do that yet.", game.title)));
    }
    let is_strange = |addon: &&Setup| of(&addon.id).is_some_and(|n| !n.is_addon() || !is_game(&n.root_id));
    match addons.iter().find(is_strange) {
        Some(addon) => Err(Error::new(format!("\"{}\" does not belong to {}.", addon.title, game.title))),
        None => Ok(()),
    }
}

fn product(setup: &Setup, notes: &[Notes]) -> Product {
    let notes = notes.iter().find(|notes| notes.game_id == setup.id);
    Product {
        id: setup.id.clone(),
        version: setup.version.clone(),
        build: notes.map_or_else(|| setup.build.clone(), |notes| notes.build.clone()),
        has_notes: notes.is_some(),
    }
}

/// What each installer has to bring. A file that several have is only in the first one's, and so are all folders.
fn contents(order: &Order) -> Result<Vec<Contents>> {
    let all = order.setups.iter().map(|setup| setup.files(&order.wants)).collect::<std::result::Result<Vec<_>, _>>();
    let mut all = all.map_err(|refusal| Error::new(refusal.to_string()))?;
    if all.is_empty() {
        return Err(Error::new("There is nothing to install."));
    }
    let files = all.iter().flat_map(names_in);
    let listed: Vec<String> = all.iter().flat_map(|contents| contents.folders.clone()).collect();
    let mut layout = arrange(files.collect(), &listed)
        .map_err(|e| Error::new(format!("These installers do not fit together: {e}")))?;
    let mut paths = layout.files.into_iter();
    for contents in &mut all {
        contents.files.retain_mut(|file| match paths.next().flatten() {
            Some(path) => {
                file.path = path;
                true
            }
            None => false,
        });
        contents.folders = std::mem::take(&mut layout.folders);
    }
    Ok(all)
}

/// The files, for comparing their names.
pub(super) fn names_in(contents: &Contents) -> Vec<GameFile> {
    let name = |file: &Item| GameFile { path: file.path.clone(), size: file.size, checksum: file.checksum.clone() };
    contents.files.iter().map(name).collect()
}

/// All folders that these files need or that are listed on their own.
fn folders(contents: &[Contents]) -> HashSet<&str> {
    let mut all = HashSet::new();
    for contents in contents {
        for file in &contents.files {
            all.extend(file.path.match_indices('/').filter_map(|(at, _)| file.path.get(..at)));
        }
        for folder in &contents.folders {
            all.extend(folder.match_indices('/').filter_map(|(at, _)| folder.get(..at)));
            all.insert(folder);
        }
    }
    all
}

/// The names that the new folder may have, the best one first.
fn names(order: &Order) -> impl Iterator<Item = String> + use<> {
    let name = folder_name(order.setups.first().map(|game| game.title.as_str()).unwrap_or_default());
    let first = [name.clone(), format!("{name} (GOG)")];
    first.into_iter().chain((2..MOST_NAMES).map(move |number| format!("{name} (GOG {number})")))
}

fn free_name(root: &Tree, names: &mut impl Iterator<Item = String>) -> Result<String> {
    for name in names {
        if root.stat(&name).map_err(|e| trouble(root, &name, &e))?.is_none() {
            return Ok(name);
        }
    }
    Err(Error::at(root.path(), "too many folders here have the name of this game"))
}

/// Fails unless exactly these files and folders are there, each file with its size.
fn must_be_as_unpacked(work: &Tree, files: &[Kept], mut folders: HashSet<&str>) -> Result<()> {
    let changed = |path: &str| {
        Error::new(format!("\"{}\" was changed by something else while the game was installed", shown(path)))
    };
    let mut files: HashMap<&str, u64> = files.iter().map(|file| (file.path.as_str(), file.size)).collect();
    let mut open = vec![String::new()];
    while let Some(folder) = open.pop() {
        for entry in work.list(&folder).map_err(|e| trouble(work, &folder, &e))? {
            let path = if folder.is_empty() { entry.name } else { format!("{folder}/{}", entry.name) };
            let is_right = match entry.what {
                What::File => files.remove(path.as_str()) == Some(entry.size),
                What::Folder => folders.remove(path.as_str()),
                What::Link | What::Other => false,
            };
            if !is_right {
                return Err(changed(&path));
            }
            if entry.what == What::Folder {
                open.push(path);
            }
        }
    }
    files.into_keys().chain(folders).min().map_or(Ok(()), |missing| Err(changed(missing)))
}

// ---- what to say

fn sentence(e: &Error) -> String {
    let text = e.to_string();
    if text.ends_with(['.', '?', '!']) { text } else { text + "." }
}

fn nothing(e: &Error) -> Error {
    Error::new(format!("{} Nothing was installed.", sentence(e)))
}

fn unclear(record: &Record, e: &Error) -> Error {
    Error::new(format!(
        "{} The game may be in its folder already, but the install is not finished: {}. Nothing was deleted. MachineCove \
         looks at it again when it opens.",
        sentence(e),
        record.place().display()
    ))
}
