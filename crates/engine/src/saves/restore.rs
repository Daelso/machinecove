//! Restoring a backup without ever losing the saves that are there.
//!
//! The present saves are backed up first. Then they are moved aside, file by file, and the ones from the backup are
//! moved in. A journal says how far that got. If anything stops it, [`settle`] goes by the journal and puts
//! everything back, or finishes when the restore already counted.
//!
//! A file is only ever deleted once the same contents are in a backup that was read back and checked. Nothing here
//! may depend on code that runs when something is dropped: when the power goes, no code runs.

use super::look::{Haul, Item, Roots, Trees, below};
use super::store::{self, Backup, Details, Kept, Order, Sort, Spot, read_item, read_kept};
use super::{Step, WORK_FOLDER, Watch};
use crate::control::Playing;
use crate::files::in_words;
use crate::size::must_fit;
use crate::tree::{Entry, Tree, What};
use crate::{Error, Result, files};
use machinecove_core::saves::{Place, Root};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const VERSION: u32 = 1;

/// The game to restore, and what is needed for it.
#[derive(Clone, Copy)]
pub struct Job<'a> {
    pub roots: &'a Roots,
    pub app_id: u32,
    pub title: &'a str,
    pub account: u32,
    /// Where new backups go.
    pub spot: &'a Spot,
    /// The one among MachineCove's own files, for when the other is not there and waiting is worse.
    pub own_spot: &'a Spot,
    /// Every place that may hold a backup.
    pub spots: &'a [Spot],
    /// The folder for journals.
    pub journals: &'a Path,
    /// The places that the user was shown and wants to have restored. A backup may come from anywhere, so what it
    /// says about itself is not enough.
    pub agreed: &'a [Place],
    pub playing: &'a dyn Fn() -> Playing,
    pub free: &'a dyn Fn(&Path) -> Result<u64>,
    pub now: SystemTime,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Restored {
    /// The copy of what was there before. `None` if there was nothing.
    pub safety: Option<PathBuf>,
    /// A backup of what a game wrote at the very last moment.
    pub found: Option<PathBuf>,
    /// If not, the files that were moved aside are still there, and [`settle`] removes them another time.
    pub is_clean: bool,
}

/// What came of looking after an unfinished restore.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Settled {
    /// There was none, or it had not touched any saves.
    Nothing,
    /// The saves from before the restore are back.
    PutBack {
        /// A backup of the saves that were there instead, if the game ran in between.
        found: Option<PathBuf>,
    },
    /// The restore had counted already. Now its leftovers are gone too.
    Finished { found: Option<PathBuf> },
    /// It cannot be done now, for this reason.
    Waiting(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Stage {
    /// No save was touched yet.
    Preparing,
    /// Saves are being moved. Everything has to be put back.
    Swapping,
    /// The restore counts. What was moved aside can go.
    Done,
    /// All saves are where they belong. Only empty folders and this journal are left.
    Over,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Journal {
    version: u32,
    /// In the name of the work folders.
    id: String,
    app_id: u32,
    title: String,
    account: u32,
    stage: Stage,
    roots: Roots,
    /// The one that is being restored.
    backup: PathBuf,
    safety: Option<PathBuf>,
    places: Vec<Place>,
    /// The files that were there, as they are in the safety copy.
    out: Vec<Kept>,
    /// The files of the backup, with the paths they get here.
    put: Vec<Kept>,
    /// The folders that were there.
    old_folders: Vec<(Root, String)>,
    /// The folders of the backup, with the paths they get here.
    folders: Vec<(Root, String)>,
    /// Those of them that did not exist.
    new_folders: Vec<(Root, String)>,
    /// Where files were that putting back moved out of the way, to look at them once more and delete them.
    #[serde(default)]
    gone: Vec<(Root, String)>,
    /// Backups of saves that turned up unexpectedly.
    #[serde(default)]
    found: Vec<PathBuf>,
}

const CLOSE_IT: &str = "Close the game, and any other game, and open MachineCove again.";

/// Passes every step on as this one, which cannot be cancelled.
struct Firm<'a>(Step, &'a dyn Watch);

impl Watch for Firm<'_> {
    fn step(&self, _: Step) -> Result<()> {
        self.1.step(self.0)
    }
}

impl Journal {
    fn work(&self) -> String {
        format!("{WORK_FOLDER}{}", self.id)
    }

    // Numbers instead of names, so that no path gets too long.
    fn out_name(&self, number: usize) -> String {
        format!("{}/out/{number}", self.work())
    }

    fn put_name(&self, number: usize) -> String {
        format!("{}/put/{number}", self.work())
    }

    fn gone_name(&self, number: usize) -> String {
        format!("{}/gone/{number}", self.work())
    }

    /// The roots in which this restore changes anything, or has to look after a folder.
    fn used(&self) -> BTreeSet<Root> {
        let files = self.out.iter().chain(&self.put).map(|k| k.root);
        files.chain(self.new_folders.iter().chain(&self.old_folders).map(|(root, _)| *root)).collect()
    }

    /// The old file with this number, if it was moved aside.
    fn aside(&self, trees: &Trees, number: usize, kept: &Kept) -> Result<Option<Item>> {
        moved(trees, kept.root, &kept.path, self.out_name(number))
    }

    /// Old files that were changed after they were moved aside.
    fn changed(&self, trees: &Trees, watch: &dyn Watch) -> Result<Vec<Item>> {
        let mut all = Vec::new();
        for (number, kept) in self.out.iter().enumerate() {
            if let Some(item) = self.aside(trees, number, kept)?
                && !read_item(trees, &item, |_| watch.step(Step::CleaningUp))?.is_same(kept)
            {
                all.push(item);
            }
        }
        Ok(all)
    }

    /// The files that putting back moved out of the way and did not delete yet.
    fn gone(&self, trees: &Trees) -> Result<Vec<Item>> {
        let mut all = Vec::new();
        for (number, (root, path)) in self.gone.iter().enumerate() {
            all.extend(moved(trees, *root, path, self.gone_name(number))?);
        }
        Ok(all)
    }
}

/// The file that was moved from this path to another name, if it is there.
fn moved(trees: &Trees, root: Root, path: &str, name: String) -> Result<Option<Item>> {
    let tree = tree_of(trees, root)?;
    let entry = tree.stat(&name).map_err(|e| trouble(tree, &name, &e))?;
    Ok(entry.map(|e| Item {
        root,
        path: path.to_string(),
        size: e.size,
        time: e.time,
        mode: e.mode,
        device: e.device,
        elsewhere: Some(name),
    }))
}

impl Job<'_> {
    fn journal_file(&self) -> PathBuf {
        self.journals.join(format!("{}.json", self.app_id))
    }

    fn write(&self, journal: &Journal) -> Result<()> {
        let bytes = serde_json::to_vec(journal).map_err(|e| Error::new(e.to_string()))?;
        let is_first = !self.journals.exists();
        files::replace(&self.journal_file(), &bytes)?;
        // A journal in a folder that is gone after a power cut is no journal.
        if is_first { files::sync_folder(self.journals).map_err(|e| Error::at(self.journals, e)) } else { Ok(()) }
    }

    /// Where this backup is now. The card it is on may have another path than before.
    fn whereabouts(&self, file: &Path) -> Option<PathBuf> {
        let known = || self.spots.iter().chain([self.spot, self.own_spot]);
        file.is_file()
            .then(|| file.to_path_buf())
            .or_else(|| known().find_map(|s| s.find(self.app_id, file.file_name()?)))
    }

    fn read(&self) -> Result<Option<Journal>> {
        self.load()?.transpose()
    }

    /// The inner error is for a journal that makes no sense. One that cannot be read now, or that a newer version
    /// wrote, may still be of use.
    fn load(&self) -> Result<Option<Result<Journal>>> {
        #[derive(Deserialize)]
        struct Format {
            version: u32,
        }
        let path = self.journal_file();
        let Some(bytes) = files::read(&path)? else { return Ok(None) };
        if serde_json::from_slice::<Format>(&bytes).is_ok_and(|f| f.version > VERSION) {
            return Err(Error::at(&path, "written by a newer version of MachineCove"));
        }
        Ok(Some(serde_json::from_slice(&bytes).map_err(|_| {
            Error::at(&path, "the notes on an unfinished restore cannot be read, so its saves are left alone")
        })))
    }

    fn forget(&self) -> Result<()> {
        let path = self.journal_file();
        fs::remove_file(&path).and_then(|()| files::sync_folder(&path)).map_err(|e| Error::at(&path, in_words(&e)))
    }

    /// Backs up saves that turned up unexpectedly.
    fn back_up_found(&self, journal: &Journal, trees: &Trees, haul: &Haul, watch: &dyn Watch) -> Result<Backup> {
        let spot = if self.spot.is_there() { self.spot } else { self.own_spot };
        let order = Order {
            trees,
            haul,
            places: &journal.places,
            app_id: journal.app_id,
            title: &journal.title,
            account: journal.account,
            sort: Sort::Found,
            now: self.now,
            free: self.free,
        };
        store::make(spot, &order, watch)
    }
}

/// Puts the saves of a backup in place of the present ones.
pub fn restore(job: &Job, backup: &Path, watch: &dyn Watch) -> Result<Restored> {
    if job.journal_file().exists() {
        return Err(Error::new("An earlier restore of this game is not finished yet, so nothing was changed."));
    }
    must_not_play(job)?;
    let details = store::check(backup, watch)?;
    if details.app_id != job.app_id {
        return Err(Error::at(backup, "this backup belongs to another game"));
    }
    let places = |all: &[Place]| all.iter().cloned().collect::<BTreeSet<_>>();
    if places(&details.places) != places(job.agreed) {
        return Err(Error::at(backup, "this backup is for other folders than the ones shown, so nothing was changed"));
    }
    let trees = open_for(job, &details)?;
    let landing = Landing::find(&trees, &details)?;
    let haul = trees.collect(&details.places, watch)?;
    check_drives(&trees, &haul)?;
    check_space(job, &details, &haul)?;

    let safety = if haul.files.is_empty() { None } else { Some(copy_for_safety(job, &details, &trees, &haul, watch)?) };
    let out = safety.as_ref().and_then(|s| s.details.as_ref()).map(|d| d.files.clone()).unwrap_or_default();
    let mut journal = Journal {
        version: VERSION,
        id: store::random_id().map_err(|e| Error::new(e.to_string()))?,
        app_id: job.app_id,
        title: job.title.to_string(),
        account: job.account,
        stage: Stage::Preparing,
        roots: job.roots.clone(),
        backup: backup.to_path_buf(),
        safety: safety.map(|s| s.file),
        places: details.places.clone(),
        out,
        put: landing.files,
        old_folders: haul.folders.clone(),
        folders: landing.folders,
        new_folders: landing.new_folders,
        gone: Vec::new(),
        found: Vec::new(),
    };
    watch.step(Step::Unpacking { done: 0, all: details.bytes() })?;
    job.write(&journal)?;
    if let Err(e) = prepare(job, &journal, backup, &details, &trees, watch) {
        // No save was touched. If this fails, the journal is still there to do it later.
        let _ = put_away(job, &journal, &trees, &Firm(Step::CleaningUp, watch));
        return Err(e);
    }

    let firm = Firm(Step::Swapping, watch);
    journal.stage = Stage::Swapping;
    let swapped = firm.step(Step::Swapping).and_then(|()| job.write(&journal)).and_then(|()| {
        swap(&journal, &trees, &firm)?;
        // Not only the saves: the journal may be on another drive, and must not be ahead of them.
        firm.step(Step::Swapping)?;
        sync(&journal, &trees)?;
        firm.step(Step::Swapping)
    });
    if let Err(e) = swapped {
        return Err(Error::new(match conclude(job, &journal, true, watch) {
            Ok(Settled::Waiting(why)) => format!("{e} The saves from before are kept, but not in place yet. {why}"),
            Ok(_) => format!("{e} The saves from before are back in place."),
            Err(second) => format!(
                "{e} The saves from before are kept, but not in place yet. MachineCove tries again when it opens. {second}"
            ),
        }));
    }
    journal.stage = Stage::Done;
    // If this fails, nobody knows which of the two is on the disk. The next look at it tells, so nothing is touched.
    job.write(&journal)?;

    let safety = journal.safety.clone();
    Ok(match conclude(job, &journal, true, watch) {
        Ok(Settled::Finished { found }) => Restored { safety, found, is_clean: true },
        _ => Restored { safety, found: None, is_clean: false },
    })
}

/// The restores that did not come to their end: the game's number and title, and the backups they still need.
pub(super) fn open_ones(journals: &Path) -> Result<Vec<(u32, String, Vec<PathBuf>)>> {
    let entries = match fs::read_dir(journals) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        other => other.map_err(|e| Error::at(journals, in_words(&e)))?,
    };
    let mut all = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().into_string().unwrap_or_default();
        let Some(app_id) = name.strip_suffix(".json").and_then(|n| n.parse().ok()) else { continue };
        // One that cannot be read counts too: its game must be left alone.
        let journal = fs::read(entry.path()).ok().and_then(|b| serde_json::from_slice::<Journal>(&b).ok());
        all.push(match journal {
            Some(j) => (app_id, j.title, std::iter::once(j.backup).chain(j.safety).collect()),
            None => (app_id, String::new(), Vec::new()),
        });
    }
    all.sort();
    Ok(all)
}

/// Looks after a restore of this game that did not come to its end.
pub fn settle(job: &Job, watch: &dyn Watch) -> Result<Settled> {
    match job.read()? {
        Some(journal) => conclude(job, &journal, false, watch),
        None => Ok(Settled::Nothing),
    }
}

/// What came of leaving an unfinished restore as it is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GivenUp {
    /// These copies from before a restore are the user's own backups now.
    Kept(Vec<PathBuf>),
    /// Nothing was done yet, because the copy from before the restore is not there.
    Missing(PathBuf),
    /// The user went on without the copy. It becomes one of their own as soon as it is there again.
    Without(PathBuf),
}

/// Notes a copy that has to become the user's own once it is there again.
pub type Remember<'a> = &'a dyn Fn(&Path) -> Result<()>;

/// Leaves an unfinished restore as it is, because the user wants that. Changes no save, wherever it is by now, and makes
/// the copy from before the restore one of the user's own, so that it is never dropped. If that copy is not there, it is
/// given to `remember`, and without that nothing happens.
pub fn give_up(job: &Job, remember: Option<Remember>) -> Result<GivenUp> {
    let done = match job.load()? {
        None => GivenUp::Kept(Vec::new()),
        Some(Ok(Journal { safety: None, .. })) => GivenUp::Kept(Vec::new()),
        Some(Ok(Journal { safety: Some(safety), .. })) => match (job.whereabouts(&safety), remember) {
            (Some(file), _) => GivenUp::Kept(vec![make_own(file)?]),
            (None, None) => return Ok(GivenUp::Missing(safety)),
            (None, Some(remember)) => {
                remember(&safety)?;
                GivenUp::Without(safety)
            }
        },
        // Nobody knows which copy it was, so all of this game stay.
        Some(Err(_)) => {
            let mut kept = Vec::new();
            for spot in job.spots.iter().chain([job.own_spot]).filter(|s| s.is_there()) {
                for copy in spot.list(job.app_id)?.into_iter().filter(|b| b.sort == Sort::Safety) {
                    kept.push(make_own(copy.file)?);
                }
            }
            GivenUp::Kept(kept)
        }
    };
    if job.journal_file().exists() {
        job.forget()?;
    }
    Ok(done)
}

/// Makes a copy from before a restore one of the user's own backups, whatever state it is in.
pub(super) fn make_own(file: PathBuf) -> Result<PathBuf> {
    Ok(store::keep(&Backup { file, sort: Sort::Safety, bytes: 0, details: None })?.file)
}

/// `is_fresh` if both backups were checked just now.
fn conclude(job: &Job, journal: &Journal, is_fresh: bool, watch: &dyn Watch) -> Result<Settled> {
    let has_moved = matches!(journal.stage, Stage::Swapping | Stage::Done);
    if has_moved && (job.playing)() != Playing::No {
        return Ok(Settled::Waiting(CLOSE_IT.into()));
    }
    let mut roots = Roots { proton: None, game: None };
    for root in journal.used() {
        // The game may have been moved since, or its drive may have another path. Its work folder tells.
        let known = [job.roots.path(root), journal.roots.path(root)];
        let mut known = known.into_iter().flatten().filter(|p| p.is_dir());
        let has_work = |p: &&Path| p.join(journal.work()).is_dir();
        let found = if has_moved { known.find(has_work) } else { known.clone().find(has_work).or(known.next()) };
        let Some(found) = found else {
            let folder = journal.roots.path(root).or(job.roots.path(root)).unwrap_or(Path::new(""));
            return Ok(Settled::Waiting(if folder.is_dir() {
                format!("What was moved aside for it is not in {} any more.", folder.display())
            } else {
                format!("{} is not there. Is its drive missing?", folder.display())
            }));
        };
        match root {
            Root::Proton => roots.proton = Some(found.to_path_buf()),
            Root::Game => roots.game = Some(found.to_path_buf()),
        }
    }
    let trees = roots.open()?;
    match journal.stage {
        Stage::Preparing | Stage::Over => {
            put_away(job, journal, &trees, &Firm(Step::CleaningUp, watch))?;
            Ok(Settled::Nothing)
        }
        Stage::Swapping => put_back(job, journal, &trees, is_fresh, &Firm(Step::PuttingBack, watch)),
        Stage::Done => clean_up(job, journal, &trees, is_fresh, &Firm(Step::CleaningUp, watch)),
    }
}

fn must_not_play(job: &Job) -> Result<()> {
    match (job.playing)() {
        Playing::No => Ok(()),
        Playing::Yes => Err(Error::new("This game is running, so nothing was changed. Close it and try again.")),
        Playing::Unknown => Err(Error::new(
            "A game is running, and it may be this one, so nothing was changed. Close all games and try again.",
        )),
    }
}

/// Opens the game's folders, if all that the backup needs are there.
fn open_for(job: &Job, details: &Details) -> Result<Trees> {
    let needs = |root| details.files.iter().any(|f| f.root == root) || details.folders.iter().any(|f| f.0 == root);
    if needs(Root::Proton) && job.roots.proton.is_none() {
        return Err(Error::new("Proton has no data for this game yet. Start the game once, close it, and try again."));
    }
    if needs(Root::Game) && job.roots.game.is_none() {
        return Err(Error::new("The game's own folder is not there, and this backup needs it."));
    }
    job.roots.open()
}

/// What a folder is called here, and what is in it if it exists.
type Known = (String, Option<Vec<Entry>>);

/// Where the files and folders of a backup go here. Folders that exist under a name that differs only in capital and
/// small letters are used as they are, because they are the same to a game.
struct Landing {
    files: Vec<Kept>,
    folders: Vec<(Root, String)>,
    new_folders: Vec<(Root, String)>,
}

impl Landing {
    fn find(trees: &Trees, details: &Details) -> Result<Self> {
        let mut all = Self { files: Vec::new(), folders: Vec::new(), new_folders: Vec::new() };
        let mut folders: BTreeSet<(Root, String)> = details.folders.iter().cloned().collect();
        let paths = details.files.iter().map(|f| (f.root, &f.path));
        for (root, path) in paths.chain(details.folders.iter().map(|(r, p)| (*r, p))) {
            folders.extend(path.match_indices('/').filter_map(|(i, _)| Some((root, path.get(..i)?.to_string()))));
        }
        // Sorted, so each folder comes after the one it is in. `None` for the inside of one that does not exist yet.
        let mut known: BTreeMap<(Root, String), Known> = BTreeMap::new();
        let mut taken: BTreeMap<(Root, String), String> = BTreeMap::new();
        for (root, tree) in [Root::Proton, Root::Game].into_iter().filter_map(|r| Some((r, trees.tree(r)?))) {
            known.insert((root, String::new()), (String::new(), Some(inside(tree, "")?)));
        }
        for (root, path) in folders {
            let (above, name) = path.rsplit_once('/').unwrap_or(("", &path));
            let (Some(tree), Some((above, entries))) = (trees.tree(root), known.get(&(root, above.to_string()))) else {
                return Err(Error::new("A folder that this backup needs is not there."));
            };
            let same = same_name(entries.as_deref().unwrap_or_default(), name);
            let exact = same.iter().find(|e| e.name == name);
            let refuse = |why: &str| Err(Error::at(&tree.path().join(above).join(name), why));
            let entry = match (exact, same.as_slice()) {
                (Some(entry), _) => Some(*entry),
                (None, []) => None,
                (None, [one]) => Some(*one),
                (None, several) => {
                    let names: Vec<&str> = several.iter().map(|e| e.name.as_str()).collect();
                    return refuse(&format!("there are several folders with this name: {}", names.join(", ")));
                }
            };
            let landed = below(above, entry.map_or(name, |e| &e.name));
            let entries = match entry {
                Some(e) if e.what == What::Link => return refuse("this is a link, and MachineCove does not follow it"),
                Some(e) if e.what != What::Folder => return refuse("something else is in the way of a folder"),
                Some(e) if e.device != tree.device() => {
                    return refuse("this folder is on another drive than the rest, which cannot be restored safely");
                }
                Some(_) => Some(inside(tree, &landed)?),
                None => {
                    all.new_folders.push((root, landed.clone()));
                    None
                }
            };
            if let Some(other) = taken.insert((root, landed.clone()), path.clone()) {
                return refuse(&format!("\"{other}\" and \"{path}\" of the backup would become one folder here"));
            }
            all.folders.push((root, landed.clone()));
            known.insert((root, path), (landed, entries));
        }
        for file in &details.files {
            let (above, name) = file.path.rsplit_once('/').unwrap_or(("", &file.path));
            let Some((above, entries)) = known.get(&(file.root, above.to_string())) else {
                return Err(Error::new("A folder that this backup needs is not there."));
            };
            // Present files of this name belong to the same place, so they are moved aside. Anything else is not.
            if let Some(e) =
                same_name(entries.as_deref().unwrap_or_default(), name).iter().find(|e| e.what != What::File)
            {
                let path = trees.tree(file.root).map(|t| t.path().join(above).join(&e.name)).unwrap_or_default();
                return Err(Error::at(&path, "a link or a folder is in the way of a file"));
            }
            all.files.push(Kept { path: below(above, name), ..file.clone() });
        }
        Ok(all)
    }
}

fn inside(tree: &Tree, folder: &str) -> Result<Vec<Entry>> {
    tree.list(folder).map_err(|e| Error::at(&tree.path().join(folder), in_words(&e)))
}

fn same_name<'a>(entries: &'a [Entry], name: &str) -> Vec<&'a Entry> {
    let name = name.to_lowercase();
    entries.iter().filter(|e| e.name.to_lowercase() == name).collect()
}

/// Moving is only safe within one drive.
fn check_drives(trees: &Trees, haul: &Haul) -> Result<()> {
    for file in &haul.files {
        if let Some(tree) = trees.tree(file.root).filter(|t| t.device() != file.device) {
            let why = "this file is on another drive than the rest, which cannot be restored safely";
            return Err(Error::at(&tree.path().join(&file.path), why));
        }
    }
    Ok(())
}

/// The safety copy and the unpacked files have to fit at the same time.
fn check_space(job: &Job, details: &Details, haul: &Haul) -> Result<()> {
    let mut needs: BTreeMap<u64, (&Path, u64)> = BTreeMap::new();
    let mut add = |path, bytes: u64| {
        let there = Path::ancestors(path).find_map(|p| p.metadata().ok());
        let need = needs.entry(there.map_or(0, |m| m.dev())).or_insert((path, 0));
        need.1 = need.1.saturating_add(bytes);
    };
    add(job.spot.path(), haul.bytes());
    for root in [Root::Proton, Root::Game] {
        let bytes = details.files.iter().filter(|f| f.root == root).map(|f| f.size).fold(0, u64::saturating_add);
        if let Some(path) = job.roots.path(root) {
            add(path, bytes);
        }
    }
    needs.values().try_for_each(|(path, bytes)| must_fit(path, *bytes, job.free))
}

fn copy_for_safety(job: &Job, details: &Details, trees: &Trees, haul: &Haul, watch: &dyn Watch) -> Result<Backup> {
    let order = Order {
        trees,
        haul,
        places: &details.places,
        app_id: job.app_id,
        title: job.title,
        account: job.account,
        sort: Sort::Safety,
        now: job.now,
        free: job.free,
    };
    store::make(job.spot, &order, watch)
        .map_err(|e| Error::new(format!("The present saves could not be backed up, so nothing was restored. {e}")))
}

/// Everything up to the moment when the first save is moved.
fn prepare(
    job: &Job,
    journal: &Journal,
    backup: &Path,
    details: &Details,
    trees: &Trees,
    watch: &dyn Watch,
) -> Result<()> {
    let (mut done, all) = (0, details.bytes());
    for root in journal.used() {
        let tree = tree_of(trees, root)?;
        for folder in [journal.work(), format!("{}/out", journal.work()), format!("{}/put", journal.work())] {
            watch.step(Step::Unpacking { done, all })?;
            tree.create_folder(&folder).map_err(|e| trouble(tree, &folder, &e))?;
        }
    }
    let mut zip = store::open(backup)?;
    for (number, (kept, landed)) in details.files.iter().zip(&journal.put).enumerate() {
        let tree = tree_of(trees, kept.root)?;
        unpack(&mut zip, backup, kept, tree, &journal.put_name(number), |piece| {
            watch.step(Step::Unpacking { done, all })?;
            done += piece as u64;
            Ok(())
        })
        .map_err(|e| Error::new(format!("{} could not be unpacked, so nothing was restored. {e}", landed.path)))?;
    }
    watch.step(Step::Unpacking { done, all })?;
    sync(journal, trees)?;

    must_not_play(job)?;
    let changed = || Error::new("The saves changed meanwhile, so nothing was restored. Close the game and try again.");
    let haul = trees.collect(&journal.places, watch)?;
    let bytes = haul.bytes();
    let mut now = Vec::new();
    for item in &haul.files {
        watch.step(Step::Checking { done: 0, all: bytes })?;
        now.push(read_item(trees, item, |_| watch.step(Step::Checking { done: 0, all: bytes }))?);
    }
    let is_same = now.len() == journal.out.len() && now.iter().zip(&journal.out).all(|(a, b)| a.is_same(b));
    if !is_same || haul.folders != journal.old_folders {
        return Err(changed());
    }
    must_not_play(job)
}

/// Writes one file of a backup to a new file here.
fn unpack(
    zip: &mut zip::ZipArchive<io::BufReader<fs::File>>,
    backup: &Path,
    kept: &Kept,
    tree: &Tree,
    to: &str,
    mut each: impl FnMut(usize) -> Result<()>,
) -> Result<()> {
    each(0)?;
    // The owner must be able to read and write, or the game cannot.
    let mut file = tree.create(to, kept.mode | 0o600).map_err(|e| trouble(tree, to, &e))?;
    read_kept(zip, backup, kept, |piece| {
        each(piece.len())?;
        file.write_all(piece).map_err(|e| trouble(tree, to, &e))
    })?;
    // Some file systems cannot store every time. The contents matter more.
    let _ = file.set_modified(kept.time());
    Ok(())
}

fn swap(journal: &Journal, trees: &Trees, watch: &dyn Watch) -> Result<()> {
    for (number, kept) in journal.out.iter().enumerate() {
        watch.step(Step::Swapping)?;
        let tree = tree_of(trees, kept.root)?;
        tree.move_new(&kept.path, &journal.out_name(number)).map_err(|e| trouble(tree, &kept.path, &e))?;
    }
    for (root, folder) in &journal.new_folders {
        watch.step(Step::Swapping)?;
        let tree = tree_of(trees, *root)?;
        tree.create_folder(folder).map_err(|e| trouble(tree, folder, &e))?;
    }
    for (number, kept) in journal.put.iter().enumerate() {
        watch.step(Step::Swapping)?;
        let tree = tree_of(trees, kept.root)?;
        tree.move_new(&journal.put_name(number), &kept.path).map_err(|e| trouble(tree, &kept.path, &e))?;
    }
    Ok(())
}

/// What backups that were read back and checked hold, by size and contents. Only what is in here may be deleted.
struct Copies<'a> {
    job: &'a Job<'a>,
    /// Backups that are read when they are first needed.
    unread: Vec<PathBuf>,
    sums: BTreeSet<(u64, String)>,
}

impl<'a> Copies<'a> {
    fn new(job: &'a Job, unread: Vec<PathBuf>) -> Self {
        Self { job, unread, sums: BTreeSet::new() }
    }

    fn add(&mut self, files: &[Kept]) {
        self.sums.extend(files.iter().map(|k| (k.size, k.sha256.clone())));
    }

    fn has(&mut self, kept: &Kept, watch: &dyn Watch) -> bool {
        let wanted = (kept.size, kept.sha256.clone());
        while !self.sums.contains(&wanted) {
            let Some(file) = self.unread.pop() else { return false };
            // By now it may be damaged, or on a card that is not there. Then it holds nothing.
            if let Some(details) = self.job.whereabouts(&file).and_then(|f| store::check(&f, watch).ok()) {
                self.add(&details.files);
            }
        }
        true
    }

    /// Backs up saves that turned up unexpectedly. The journal remembers it, so that it is not done again each time
    /// something else goes wrong after it.
    fn make(&mut self, journal: &mut Journal, trees: &Trees, haul: &Haul, watch: &dyn Watch) -> Result<()> {
        let made = self.job.back_up_found(journal, trees, haul, watch)?;
        self.add(made.details.as_ref().map(|d| d.files.as_slice()).unwrap_or_default());
        journal.found.push(made.file);
        self.job.write(journal)
    }

    /// Deletes files that are in a work folder, after backing up those that no backup has yet. A program that had one
    /// open may have gone on writing to it.
    fn drop_all(&mut self, journal: &mut Journal, trees: &Trees, items: &[Item], watch: &dyn Watch) -> Result<()> {
        let mut late = Haul::default();
        for item in items {
            let kept = read_item(trees, item, |_| watch.step(Step::CleaningUp))?;
            if !self.has(&kept, watch) {
                late.files.push(item.clone());
            }
        }
        if !late.files.is_empty() {
            self.make(journal, trees, &late, watch)?;
        }
        // A game that was started meanwhile may have opened one before it was moved, and would write into nothing.
        if !items.is_empty() && (self.job.playing)() != Playing::No {
            return Err(Error::new(CLOSE_IT));
        }
        for item in items {
            watch.step(Step::CleaningUp)?;
            let tree = tree_of(trees, item.root)?;
            let failed = |e: io::Error| trouble(tree, item.at(), &e);
            let now = tree.stat(item.at()).map_err(failed)?;
            if now.is_none_or(|now| (now.size, now.time) != (item.size, item.time)) {
                return Err(Error::at(&tree.path().join(item.at()), "this file changed meanwhile, so it was kept"));
            }
            tree.remove(item.at()).map_err(failed)?;
        }
        Ok(())
    }
}

/// Undoes a swap that did not come to its end. Every part may have been done before.
fn put_back(job: &Job, journal: &Journal, trees: &Trees, is_fresh: bool, watch: &dyn Watch) -> Result<Settled> {
    let mut journal = journal.clone();
    let mut copies = Copies::new(job, journal.found.clone());
    if is_fresh {
        copies.add(&journal.put);
    } else {
        copies.unread.push(journal.backup.clone());
    }
    // Left when putting back was interrupted itself.
    let gone = journal.gone(trees)?;
    copies.drop_all(&mut journal, trees, &gone, watch)?;
    // Their numbers are used again below, so none of them may come back after a power cut.
    sync(&journal, trees)?;

    let is_aside = |number: usize, kept: &Kept| -> Result<bool> { Ok(journal.aside(trees, number, kept)?.is_some()) };
    let numbered: BTreeMap<(Root, &str), usize> =
        journal.out.iter().enumerate().map(|(i, k)| ((k.root, k.path.as_str()), i)).collect();
    // An old file that is in place, and not one of the backup that happens to be the same.
    let stays = |now: &Kept| -> Result<bool> {
        let Some(number) = numbered.get(&(now.root, now.path.as_str())) else { return Ok(false) };
        let Some(old) = journal.out.get(*number) else { return Ok(false) };
        Ok(old.is_same(now) && !is_aside(*number, old)?)
    };
    let from_backup: BTreeMap<(Root, &str), &Kept> =
        journal.put.iter().map(|k| ((k.root, k.path.as_str()), k)).collect();

    let haul = trees.collect(&journal.places, watch)?;
    let mut must_go = Vec::new();
    let mut is_known = true;
    for item in &haul.files {
        let now = read_item(trees, item, |_| watch.step(Step::PuttingBack))?;
        if !stays(&now)? {
            is_known &= from_backup.get(&(now.root, now.path.as_str())).is_some_and(|k| k.is_same(&now));
            must_go.push(now);
        }
    }
    // If the game ran in between, what it left is worth as much as the old saves. All of it goes into one backup.
    let was_copied = !journal.found.is_empty();
    let has_all = (is_known || was_copied) && must_go.iter().all(|now| copies.has(now, watch));
    if !must_go.is_empty() && !has_all {
        copies.make(&mut journal, trees, &haul, watch)?;
    }
    if !must_go.is_empty() {
        watch.step(Step::PuttingBack)?;
        // Reading all that may have taken long.
        if (job.playing)() != Playing::No {
            return Ok(Settled::Waiting(CLOSE_IT.into()));
        }
        // Moved first and looked at again after that, because the game could still write to them where they are.
        journal.gone = must_go.iter().map(|k| (k.root, k.path.clone())).collect();
        job.write(&journal)?;
        for (number, (root, path)) in journal.gone.iter().enumerate() {
            watch.step(Step::PuttingBack)?;
            let tree = tree_of(trees, *root)?;
            let folder = format!("{}/gone", journal.work());
            tree.create_folder(&folder).map_err(|e| trouble(tree, &folder, &e))?;
            tree.move_new(path, &journal.gone_name(number)).map_err(|e| trouble(tree, path, &e))?;
        }
        let gone = journal.gone(trees)?;
        copies.drop_all(&mut journal, trees, &gone, watch)?;
    }

    let late = journal.changed(trees, watch)?;
    copies.drop_all(&mut journal, trees, &late, watch)?;
    let mut safety = None;
    for (number, kept) in journal.out.iter().enumerate() {
        let tree = tree_of(trees, kept.root)?;
        let failed = |e: io::Error| trouble(tree, &kept.path, &e);
        let name = if journal.aside(trees, number, kept)?.is_some() {
            journal.out_name(number)
        } else if tree.stat(&kept.path).map_err(failed)?.is_some() {
            continue;
        } else {
            let (file, zip) = match &mut safety {
                Some(safety) => safety,
                None => {
                    let file = journal.safety.as_deref().ok_or_else(|| Error::new("the safety copy is missing"))?;
                    let file = job.whereabouts(file).ok_or_else(|| Error::at(file, "the safety copy is not there"))?;
                    let zip = store::open(&file)?;
                    safety.insert((file, zip))
                }
            };
            let name = format!("{}/put/back-{number}", journal.work());
            if tree.stat(&name).map_err(failed)?.is_some() {
                tree.remove(&name).map_err(failed)?;
            }
            unpack(zip, file, kept, tree, &name, |_| watch.step(Step::PuttingBack))?;
            name
        };
        watch.step(Step::PuttingBack)?;
        create_above(tree, &kept.path).map_err(failed)?;
        tree.move_new(&name, &kept.path).map_err(failed)?;
    }

    for (root, folder) in &journal.old_folders {
        let tree = tree_of(trees, *root)?;
        create_above(tree, folder).and_then(|()| tree.create_folder(folder)).map_err(|e| trouble(tree, folder, &e))?;
    }
    watch.step(Step::PuttingBack)?;
    remove_if_empty(trees, journal.new_folders.iter().chain(&haul.folders), &journal.old_folders);
    sync(&journal, trees)?;

    let haul = trees.collect(&journal.places, watch)?;
    let now = haul.files.iter().map(|i| read_item(trees, i, |_| watch.step(Step::PuttingBack)));
    let now = now.collect::<Result<Vec<Kept>>>()?;
    if now.len() != journal.out.len() || !now.iter().zip(&journal.out).all(|(a, b)| a.is_same(b)) {
        return Err(Error::new("The saves from before could not all be put back yet."));
    }
    finish(job, &journal, trees, watch)?;
    Ok(Settled::PutBack { found: journal.found.first().cloned() })
}

/// Removes what was moved aside, after a restore that counts. What the safety copy does not have, because it is
/// damaged or lost, is backed up again first.
fn clean_up(job: &Job, journal: &Journal, trees: &Trees, is_fresh: bool, watch: &dyn Watch) -> Result<Settled> {
    watch.step(Step::CleaningUp)?;
    let mut journal = journal.clone();
    let mut copies = Copies::new(job, journal.found.clone());
    match &journal.safety {
        Some(safety) if is_fresh && safety.is_file() => copies.add(&journal.out),
        safety => copies.unread.extend(safety.clone()),
    }
    let mut aside = Vec::new();
    for (number, kept) in journal.out.iter().enumerate() {
        aside.extend(journal.aside(trees, number, kept)?);
    }
    copies.drop_all(&mut journal, trees, &aside, watch)?;
    watch.step(Step::CleaningUp)?;
    remove_if_empty(trees, journal.old_folders.iter(), &journal.folders);
    finish(job, &journal, trees, watch)?;
    if let Some(safety) = &journal.safety {
        job.spot.prune(job.app_id, &[safety, &journal.backup]);
    }
    Ok(Settled::Finished { found: journal.found.first().cloned() })
}

/// All saves are where they belong. From here on, only empty folders and copies are removed.
fn finish(job: &Job, journal: &Journal, trees: &Trees, watch: &dyn Watch) -> Result<()> {
    watch.step(Step::CleaningUp)?;
    sync(journal, trees)?;
    watch.step(Step::CleaningUp)?;
    let journal = Journal { stage: Stage::Over, ..journal.clone() };
    job.write(&journal)?;
    put_away(job, &journal, trees, watch)
}

/// Removes the work folders, and after them the journal. Unpacked files are copies from a backup. Files that were moved
/// aside are not, so they are never removed here: then the folder is not empty, and this fails.
fn put_away(job: &Job, journal: &Journal, trees: &Trees, watch: &dyn Watch) -> Result<()> {
    let work = journal.work();
    for tree in [Root::Proton, Root::Game].into_iter().filter_map(|r| trees.tree(r)) {
        let put = format!("{work}/put");
        if tree.stat(&put).map_err(|e| trouble(tree, &put, &e))?.is_some() {
            for file in inside(tree, &put)? {
                watch.step(Step::CleaningUp)?;
                let name = below(&put, &file.name);
                tree.remove(&name).map_err(|e| trouble(tree, &name, &e))?;
            }
        }
        for folder in [put, format!("{work}/out"), format!("{work}/gone"), work.clone()] {
            watch.step(Step::CleaningUp)?;
            match tree.remove_folder(&folder) {
                Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(trouble(tree, &folder, &e)),
                _ => {}
            }
        }
    }
    watch.step(Step::CleaningUp)?;
    // Without the journal, nobody would remove a work folder that comes back after a power cut.
    sync(journal, trees)?;
    job.forget()
}

/// Removes these folders, the deepest first, where they are empty and not to be kept.
fn remove_if_empty<'a>(trees: &Trees, folders: impl Iterator<Item = &'a (Root, String)>, keep: &[(Root, String)]) {
    let keep: BTreeSet<&(Root, String)> = keep.iter().collect();
    let all: BTreeSet<&(Root, String)> = folders.filter(|f| !keep.contains(f)).collect();
    for (root, folder) in all.into_iter().rev() {
        if let Some(tree) = trees.tree(*root) {
            let _ = tree.remove_folder(folder);
        }
    }
}

fn create_above(tree: &Tree, path: &str) -> io::Result<()> {
    let mut above = path.match_indices('/').filter_map(|(i, _)| path.get(..i));
    above.try_for_each(|folder| tree.create_folder(folder).map(drop))
}

fn tree_of(trees: &Trees, root: Root) -> Result<&Tree> {
    trees.tree(root).ok_or_else(|| Error::new("The game's folder is not there."))
}

fn sync(journal: &Journal, trees: &Trees) -> Result<()> {
    for root in journal.used() {
        let tree = tree_of(trees, root)?;
        tree.sync().map_err(|e| trouble(tree, "", &e))?;
    }
    Ok(())
}

fn trouble(tree: &Tree, path: &str, e: &io::Error) -> Error {
    Error::at(&tree.path().join(path), in_words(e))
}
