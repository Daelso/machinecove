//! Save backups: where they are kept, making one, and checking one before it is trusted.
//!
//! A backup is one zip with the files under `saves/<root>/` and a description, `details.json`. It may have been on a
//! card in other machines, so nothing in it is believed before [`check`] has read all of it.

use super::look::{Haul, Item, Trees, in_words};
use super::tree::{Tree, What};
use super::{Step, WORK_FOLDER, Watch};
use crate::{Error, Result};
use machinecove_core::names::is_unsafe_to_show;
use machinecove_core::saves::{Place, Root, is_safe_path};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

const VERSION: u32 = 1;
const DETAILS: &str = "details.json";
/// More than any real backup needs: the size of its description, its places, and the length of a path.
const MOST_DETAILS: u64 = 64 * 1024 * 1024;
const MOST_PLACES: usize = 200;
const LONGEST_PATH: usize = 4096;
/// Left free on every drive.
pub const RESERVE: u64 = 64 * 1024 * 1024;
/// How many copies made before a restore are kept for each game.
pub const SAFETY_COPIES: usize = 5;
const UNFINISHED: &str = ".unfinished-";
/// The folder on a drive the user chose, and the file in it that tells this drive from others.
const FOLDER: &str = "MachineCove saves";
const MARKER: &str = ".machinecove-saves";
/// Files are read and written in pieces of this size.
const PIECE: usize = 256 * 1024;

/// Why a backup was made. Its file name says so.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sort {
    /// The user wanted it. Never deleted by itself.
    Own,
    /// Made before a restore.
    Safety,
    /// Saves that turned up where a restore was interrupted. Kept like the user's own.
    Found,
}

impl Sort {
    fn ending(self) -> &'static str {
        match self {
            Self::Own => "",
            Self::Safety => "-before-restore",
            Self::Found => "-after-interruption",
        }
    }

    fn of(name: &str) -> Self {
        let is = |sort: Self| name.contains(sort.ending());
        if is(Self::Safety) {
            Self::Safety
        } else if is(Self::Found) {
            Self::Found
        } else {
            Self::Own
        }
    }
}

/// What a backup says about itself.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Details {
    version: u32,
    pub app_id: u32,
    pub title: String,
    /// The Steam account that was in use.
    pub account: u32,
    /// In seconds since 1970.
    made: u64,
    pub places: Vec<Place>,
    pub folders: Vec<(Root, String)>,
    pub files: Vec<Kept>,
    /// How many links and the like were left out.
    pub skipped: usize,
}

impl Details {
    pub fn time(&self) -> SystemTime {
        UNIX_EPOCH.checked_add(Duration::from_secs(self.made)).unwrap_or(UNIX_EPOCH)
    }

    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).fold(0, u64::saturating_add)
    }

    pub fn newest(&self) -> Option<SystemTime> {
        self.files.iter().map(Kept::time).max()
    }
}

/// One file in a backup.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Kept {
    pub root: Root,
    pub path: String,
    pub size: u64,
    /// When it was last changed, in seconds since 1970, and the part of a second after that.
    pub(super) seconds: i64,
    pub(super) nanos: u32,
    pub mode: u32,
    pub sha256: String,
}

impl Kept {
    pub fn time(&self) -> SystemTime {
        let whole = Duration::from_secs(self.seconds.unsigned_abs());
        let start = if self.seconds < 0 { UNIX_EPOCH.checked_sub(whole) } else { UNIX_EPOCH.checked_add(whole) };
        start.and_then(|s| s.checked_add(Duration::from_nanos(self.nanos.into()))).unwrap_or(UNIX_EPOCH)
    }

    /// The same contents under the same name.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        (self.root, &self.path, self.size, &self.sha256) == (other.root, &other.path, other.size, &other.sha256)
    }
}

fn name_in_zip(root: Root, path: &str) -> String {
    let root = match root {
        Root::Proton => "proton",
        Root::Game => "game",
    };
    format!("saves/{root}/{path}")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Backup {
    pub file: PathBuf,
    pub sort: Sort,
    /// The size of the file itself.
    pub bytes: u64,
    /// `None` if it is damaged, or made by a newer version.
    pub details: Option<Details>,
}

/// Somewhere that backups are kept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spot {
    path: PathBuf,
    /// Tells a drive that the user chose from an empty folder, or from another drive in the same place.
    marker: Option<String>,
}

impl Spot {
    /// The usual one, among MachineCove's own files.
    pub fn own(data: &Path) -> Self {
        Self { path: data.join("saves"), marker: None }
    }

    /// Prepares a folder the user chose. A folder that was prepared before is used again.
    pub fn choose(folder: &Path) -> Result<Self> {
        let failed = |e: io::Error| Error::at(folder, format!("backups cannot be kept there: {}", in_words(&e)));
        let folder = folder.canonicalize().map_err(failed)?;
        let path = if marker_in(&folder).map_err(failed)?.is_some() { folder.clone() } else { folder.join(FOLDER) };
        private_folder(&path).map_err(failed)?;
        let id = match marker_in(&path).map_err(failed)? {
            Some(id) => id,
            None => mark(&path).map_err(failed)?,
        };
        Ok(Self { path, marker: Some(id) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn is_own(&self) -> bool {
        self.marker.is_none()
    }

    /// Whether this is the same folder, on whatever path.
    pub fn is_same(&self, other: &Self) -> bool {
        match (&self.marker, &other.marker) {
            (Some(a), Some(b)) => a == b,
            (None, None) => true,
            _ => false,
        }
    }

    pub fn is_there(&self) -> bool {
        self.marker.is_none() || marker_in(&self.path).ok().flatten() == self.marker
    }

    /// The same drive, which may have another path by now. `media` is where drives appear, either directly or in a
    /// folder for each user.
    pub fn found_again(&self, media: &Path) -> Option<Self> {
        if self.is_there() {
            return Some(self.clone());
        }
        let inside = |folder: &Path| fs::read_dir(folder).into_iter().flatten().flatten().map(|e| e.path());
        let drives = inside(media).flat_map(|d| inside(&d).chain(std::iter::once(d)).collect::<Vec<_>>());
        // Which part of the path was the drive's is not known, so every ending of it is tried. The marker decides.
        let endings = |drive: PathBuf| {
            let mut rest = self.path.components();
            std::iter::from_fn(move || rest.next().map(|_| drive.join(rest.as_path())))
        };
        drives.flat_map(endings).map(|path| Self { path, ..self.clone() }).find(Self::is_there)
    }

    /// The backups of one game, the newest first.
    pub fn list(&self, app_id: u32) -> Result<Vec<Backup>> {
        if !self.is_there() {
            return Err(self.missing());
        }
        let Some(folder) = self.folder_of(app_id) else { return Ok(Vec::new()) };
        let entries = fs::read_dir(&folder).map_err(|e| Error::at(&folder, in_words(&e)))?;
        let mut all: Vec<Backup> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().into_string().ok()?;
                let is_ours = name.ends_with(".zip") && !name.starts_with('.');
                let bytes = e.metadata().ok().filter(|m| is_ours && m.is_file())?.len();
                let details = describe(&e.path()).ok();
                Some(Backup { file: e.path(), sort: Sort::of(&name), bytes, details })
            })
            .collect();
        all.sort_by_key(|b| std::cmp::Reverse(age_key(&b.file)));
        Ok(all)
    }

    /// Safety copies that are too many once `more` new ones are there, the oldest last.
    pub fn surplus(&self, app_id: u32, more: usize) -> Result<Vec<PathBuf>> {
        let safety = self.list(app_id)?.into_iter().filter(|b| b.sort == Sort::Safety);
        Ok(safety.skip(SAFETY_COPIES.saturating_sub(more)).map(|b| b.file).collect())
    }

    /// Drops old safety copies, but not these. Failing to is harmless.
    pub fn prune(&self, app_id: u32, except: &[&Path]) {
        for file in self.surplus(app_id, 0).unwrap_or_default().iter().filter(|f| !except.contains(&f.as_path())) {
            let _ = fs::remove_file(file);
        }
    }

    /// The backup of this game with this file name.
    pub(super) fn find(&self, app_id: u32, name: &OsStr) -> Option<PathBuf> {
        let folder = if self.is_there() { self.folder_of(app_id)? } else { return None };
        Some(folder.join(name)).filter(|f| f.is_file())
    }

    fn folder_of(&self, app_id: u32) -> Option<PathBuf> {
        let id = app_id.to_string();
        let mut all: Vec<PathBuf> = fs::read_dir(&self.path)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| n.split(' ').next() == Some(&id)))
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        all.sort();
        all.into_iter().next()
    }

    fn missing(&self) -> Error {
        Error::at(&self.path, "this drive is not there")
    }
}

/// Orders backups by the time in their names, and those of the same second by their number.
pub(super) fn age_key(file: &Path) -> (String, u32) {
    let name = file.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let number = name.rsplit('-').next().filter(|n| n.len() < 6).and_then(|n| n.parse().ok()).unwrap_or(1);
    (name.chars().take(17).collect(), number)
}

/// The card may come from somebody else, so the marker is only believed if it is an ordinary file that looks right.
fn marker_in(folder: &Path) -> io::Result<Option<String>> {
    let found = match Tree::open(folder).and_then(|t| Ok((t.stat(MARKER)?, t))) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        other => other?,
    };
    let (Some(_), tree) = found else { return Ok(None) };
    let mut id = String::new();
    tree.read(MARKER)?.take(100).read_to_string(&mut id)?;
    if id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(Some(id));
    }
    Err(io::Error::new(io::ErrorKind::InvalidData, format!("the file {MARKER} is not one of MachineCove's")))
}

fn mark(folder: &Path) -> io::Result<String> {
    let (tree, id, new) = (Tree::open(folder)?, random_id()?, format!("{MARKER}.new"));
    // Left when this was interrupted.
    if tree.stat(&new)?.is_some() {
        tree.remove(&new)?;
    }
    let mut file = tree.create(&new, 0o600)?;
    file.write_all(id.as_bytes())?;
    file.sync_all()?;
    tree.move_new(&new, MARKER)?;
    tree.sync()?;
    Ok(id)
}

pub(super) fn random_id() -> io::Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(hex(&bytes))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Makes a folder if there is none. What is in it must not end up elsewhere, so a link will not do.
fn private_folder(path: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(path)?;
    if path.symlink_metadata()?.is_dir() {
        return Ok(());
    }
    Err(io::Error::new(io::ErrorKind::NotADirectory, format!("{} is a link", path.display())))
}

/// How much can still be written to the drive this is on.
pub fn free_space(path: &Path) -> Result<u64> {
    let there = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let drive = rustix::fs::statvfs(there).map_err(|e| Error::at(there, in_words(&e.into())))?;
    Ok(drive.f_bavail.saturating_mul(drive.f_frsize))
}

/// "1.4 GB", with the units that drives are sold in.
pub fn size_in_words(bytes: u64) -> String {
    let mut size = bytes as f64;
    if bytes == 1 {
        return "1 byte".into();
    }
    for unit in ["bytes", "KB", "MB", "GB"] {
        if size < 999.5 {
            return if size < 9.95 && unit != "bytes" {
                format!("{size:.1} {unit}")
            } else {
                format!("{size:.0} {unit}")
            };
        }
        size /= 1000.0;
    }
    format!("{size:.1} TB")
}

/// Fails if this much does not fit, with something to spare.
pub(super) fn must_fit(path: &Path, bytes: u64, free: &dyn Fn(&Path) -> Result<u64>) -> Result<()> {
    let (needed, free) = (bytes.saturating_add(RESERVE), free(path)?);
    if free < needed {
        return Err(Error::at(
            path,
            format!("not enough space: this needs {}, and {} are free", size_in_words(needed), size_in_words(free)),
        ));
    }
    Ok(())
}

/// What to back up, and how.
pub struct Order<'a> {
    pub trees: &'a Trees,
    pub haul: &'a Haul,
    pub places: &'a [Place],
    pub app_id: u32,
    pub title: &'a str,
    pub account: u32,
    pub sort: Sort,
    pub now: SystemTime,
    /// How much space a drive has left.
    pub free: &'a dyn Fn(&Path) -> Result<u64>,
}

/// Makes a backup. It only gets its name once all of it was read back and found to be right.
pub fn make(spot: &Spot, order: &Order, watch: &dyn Watch) -> Result<Backup> {
    let all = order.haul.bytes();
    watch.step(Step::Copying { done: 0, all })?;
    if !spot.is_there() {
        return Err(spot.missing());
    }
    must_fit(&spot.path, all, order.free)?;
    let folder = spot
        .folder_of(order.app_id)
        .unwrap_or_else(|| spot.path.join(format!("{} {}", order.app_id, name_for_cards(order.title)).trim_end()));
    let failed = |e: io::Error| Error::at(&folder, format!("the backup could not be written: {}", in_words(&e)));
    private_folder(&folder).map_err(failed)?;
    let shelf = Tree::open(&folder).map_err(failed)?;
    // Left by a copy of MachineCove that was stopped.
    for old in shelf.list("").map_err(failed)?.iter().filter(|e| e.what == What::File) {
        if old.name.starts_with(UNFINISHED) {
            shelf.remove(&old.name).map_err(failed)?;
        }
    }
    let made = seconds(order.now);
    let stamp = i64::try_from(made).ok().and_then(|s| jiff::Timestamp::from_second(s).ok()).unwrap_or_default();
    let base = format!("{}{}", stamp.strftime("%Y-%m-%d-%H%M%S"), order.sort.ending());
    let unfinished = format!("{UNFINISHED}{base}.zip");
    let write = || {
        fill(&shelf, &unfinished, made, order, watch)?;
        let details = check(&folder.join(&unfinished), watch)?;
        watch.step(Step::Checking { done: all, all })?;
        for number in 1..10_000 {
            let name = if number == 1 { format!("{base}.zip") } else { format!("{base}-{number}.zip") };
            match shelf.move_new(&unfinished, &name) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(failed(e)),
                Ok(()) => return Ok((folder.join(name), details)),
            }
        }
        Err(Error::at(&folder, "there are too many backups with the same time"))
    };
    let result = write();
    if result.is_err() {
        let _ = shelf.remove(&unfinished);
    }
    let (file, details) = result?;
    shelf.sync().map_err(failed)?;
    let bytes = file.metadata().map_err(failed)?.len();
    Ok(Backup { file, sort: order.sort, bytes, details: Some(details) })
}

fn fill(shelf: &Tree, name: &str, made: u64, order: &Order, watch: &dyn Watch) -> Result<()> {
    let at = shelf.path();
    let failed = |e: io::Error| Error::at(at, format!("the backup could not be written: {}", in_words(&e)));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).large_file(true);
    let mut zip = ZipWriter::new(io::BufWriter::new(shelf.create(name, 0o600).map_err(failed)?));
    let (mut done, all) = (0, order.haul.bytes());
    let mut files = Vec::new();
    for item in &order.haul.files {
        zip.start_file(name_in_zip(item.root, &item.path), options).map_err(|e| failed(e.into()))?;
        let kept = read_item(order.trees, item, |piece| {
            watch.step(Step::Copying { done, all })?;
            done += piece.len() as u64;
            zip.write_all(piece).map_err(failed)
        })?;
        watch.step(Step::Copying { done, all })?;
        files.push(kept);
    }
    let details = Details {
        version: VERSION,
        app_id: order.app_id,
        title: order.title.to_string(),
        account: order.account,
        made,
        places: order.places.to_vec(),
        folders: order.haul.folders.clone(),
        files,
        skipped: order.haul.skipped.len(),
    };
    let details = serde_json::to_vec(&details).map_err(|e| failed(e.into()))?;
    zip.start_file(DETAILS, options).map_err(|e| failed(e.into()))?;
    zip.write_all(&details).map_err(failed)?;
    let file = zip.finish().map_err(|e| failed(e.into()))?.into_inner().map_err(|e| failed(e.into_error()))?;
    file.sync_all().map_err(failed)?;
    // It is read back to see whether the drive kept it, so it must not come from memory. Not every drive can do that.
    let _ = rustix::fs::fadvise(&file, 0, None, rustix::fs::Advice::DontNeed);
    Ok(())
}

/// Reads one of the saves in pieces, and says what was in it. Fails if it changed since it was found.
pub(super) fn read_item(trees: &Trees, item: &Item, mut each: impl FnMut(&[u8]) -> Result<()>) -> Result<Kept> {
    let tree = trees.tree(item.root).ok_or_else(|| Error::new("The game's folder is not there."))?;
    let here = tree.path().join(item.at());
    let unread = |e: io::Error| Error::at(&here, format!("could not be read: {}", in_words(&e)));
    let mut file = tree.read(item.at()).map_err(unread)?;
    let mut sum = Sha256::new();
    let size = in_pieces(&mut file, unread, |piece| {
        sum.update(piece);
        each(piece)
    })?;
    let now = file.metadata().map_err(unread)?;
    if size != item.size || now.len() != item.size || now.modified().map_err(unread)? != item.time {
        return Err(Error::at(&here, "the saves changed meanwhile. Close the game and try again"));
    }
    let (seconds, nanos) = since_1970(item.time);
    let sha256 = hex(&sum.finalize());
    Ok(Kept { root: item.root, path: item.path.clone(), size, seconds, nanos, mode: item.mode, sha256 })
}

/// Reads to the end and gives the size.
fn in_pieces(
    from: &mut dyn Read,
    unread: impl Fn(io::Error) -> Error,
    mut each: impl FnMut(&[u8]) -> Result<()>,
) -> Result<u64> {
    let mut buffer = vec![0; PIECE];
    let mut size = 0;
    loop {
        match from.read(&mut buffer) {
            Ok(0) => return Ok(size),
            Ok(n) => {
                size += n as u64;
                each(buffer.get(..n).unwrap_or_default())?;
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(unread(e)),
        }
    }
}

pub(super) fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn since_1970(time: SystemTime) -> (i64, u32) {
    match time.duration_since(UNIX_EPOCH) {
        Ok(after) => (after.as_secs().cast_signed(), after.subsec_nanos()),
        Err(before) => {
            let before = before.duration();
            let (seconds, nanos) = (before.as_secs().cast_signed(), before.subsec_nanos());
            if nanos == 0 { (-seconds, 0) } else { (-seconds - 1, 1_000_000_000 - nanos) }
        }
    }
}

/// A title as a folder name that every card's file system takes.
fn name_for_cards(title: &str) -> String {
    let safe = |c: char| if "<>:\"/\\|?*".contains(c) || is_unsafe_to_show(c) { '_' } else { c };
    let name: String = title.chars().map(safe).take(60).collect();
    name.trim_end_matches(['.', ' ']).to_string()
}

fn damaged(file: &Path) -> Error {
    Error::at(file, "this backup is damaged, so it cannot be used")
}

pub(super) fn open(file: &Path) -> Result<ZipArchive<io::BufReader<File>>> {
    let opened = File::open(file).map_err(|e| Error::at(file, in_words(&e)))?;
    ZipArchive::new(io::BufReader::new(opened)).map_err(|_| damaged(file))
}

/// What a backup says about itself. Only [`check`] tells whether that is true.
fn describe(file: &Path) -> Result<Details> {
    let mut zip = open(file)?;
    let mut text = Vec::new();
    let entry = zip.by_name(DETAILS).map_err(|_| damaged(file))?;
    entry.take(MOST_DETAILS).read_to_end(&mut text).map_err(|_| damaged(file))?;
    #[derive(Deserialize)]
    struct Format {
        version: u32,
    }
    let format: Format = serde_json::from_slice(&text).map_err(|_| damaged(file))?;
    if format.version > VERSION {
        return Err(Error::at(file, "made by a newer version of MachineCove"));
    }
    let details: Details = serde_json::from_slice(&text).map_err(|_| damaged(file))?;
    let are_places = details.places.len() <= MOST_PLACES && details.places.iter().all(is_place);
    if are_places { Ok(details) } else { Err(damaged(file)) }
}

/// Not too long, and without MachineCove's own work folders.
fn is_plain(path: &str) -> bool {
    path.len() <= LONGEST_PATH && !path.split('/').any(|n| n.starts_with(WORK_FOLDER))
}

/// Whether an honest backup could have this place. The window looks into places before all of a backup is checked.
fn is_place(p: &Place) -> bool {
    // Saves are never in Windows' own folder, but a backup made to do harm would like to write there.
    let is_harmless = || p.root == Root::Game || !p.may_hold("windows");
    is_plain(&p.path) && (p.path.is_empty() || is_safe_path(&p.path)) && is_harmless()
}

/// Whether every path stays in the places of the backup, and all files can be there at the same time. This takes a while for a
/// very large backup, or for one that was made to take long.
fn is_sound(details: &Details, watch: &dyn Watch) -> Result<bool> {
    let belongs = |root: Root, test: &dyn Fn(&Place) -> bool| details.places.iter().any(|p| p.root == root && test(p));
    let files: BTreeSet<(Root, &str)> = details.files.iter().map(|f| (f.root, f.path.as_str())).collect();
    let folders: BTreeSet<(Root, &str)> = details.folders.iter().map(|(r, f)| (*r, f.as_str())).collect();
    let has_file_above = |(root, path): &(Root, &str)| {
        let mut above = path.match_indices('/').filter_map(|(i, _)| path.get(..i));
        above.any(|a| files.contains(&(*root, a)))
    };
    let is_fine = files.iter().chain(&folders).all(|(_, path)| is_plain(path))
        && files.len() == details.files.len()
        && folders.len() == details.folders.len()
        && files.is_disjoint(&folders)
        && !files.iter().chain(&folders).any(has_file_above);
    if !is_fine {
        return Ok(false);
    }
    for (root, path) in &files {
        watch.step(Step::Checking { done: 0, all: 0 })?;
        if !is_safe_path(path) || !belongs(*root, &|p| p.covers(path)) {
            return Ok(false);
        }
    }
    for (root, path) in &folders {
        watch.step(Step::Checking { done: 0, all: 0 })?;
        if !is_safe_path(path) || !belongs(*root, &|p| p.has_folder(path)) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Reads the complete backup and compares everything with its description.
pub fn check(file: &Path, watch: &dyn Watch) -> Result<Details> {
    let details = describe(file)?;
    if !is_sound(&details, watch)? {
        return Err(damaged(file));
    }
    let mut zip = open(file)?;
    if zip.len() != details.files.len() + 1 {
        return Err(damaged(file));
    }
    let (mut done, all) = (0, details.bytes());
    watch.step(Step::Checking { done, all })?;
    for kept in &details.files {
        read_kept(&mut zip, file, kept, |piece| {
            done += piece.len() as u64;
            watch.step(Step::Checking { done, all })
        })?;
    }
    Ok(details)
}

/// Hands out one file of a backup in pieces. Fails at the end if it was not what the description says.
pub(super) fn read_kept(
    zip: &mut ZipArchive<io::BufReader<File>>,
    file: &Path,
    kept: &Kept,
    mut each: impl FnMut(&[u8]) -> Result<()>,
) -> Result<()> {
    let entry = zip.by_name(&name_in_zip(kept.root, &kept.path)).map_err(|_| damaged(file))?;
    if !entry.is_file() || entry.size() != kept.size {
        return Err(damaged(file));
    }
    let mut sum = Sha256::new();
    let size = in_pieces(
        &mut entry.take(kept.size.saturating_add(1)),
        |_| damaged(file),
        |piece| {
            sum.update(piece);
            each(piece)
        },
    )?;
    if size == kept.size && hex(&sum.finalize()) == kept.sha256 { Ok(()) } else { Err(damaged(file)) }
}

/// Makes a safety copy one of the user's own backups, which are never dropped.
pub fn keep(backup: &Backup) -> Result<Backup> {
    let failed = |e: io::Error| Error::at(&backup.file, in_words(&e));
    let (shelf, name) = shelf_of(backup)?;
    let stem = name.trim_end_matches(".zip").replace(backup.sort.ending(), "");
    for number in 1..10_000 {
        let new = if number == 1 { format!("{stem}.zip") } else { format!("{stem}-{number}.zip") };
        match shelf.move_new(&name, &new) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(failed(e)),
            Ok(()) => {
                shelf.sync().map_err(failed)?;
                return Ok(Backup { file: shelf.path().join(new), sort: Sort::Own, ..backup.clone() });
            }
        }
    }
    Err(Error::at(&backup.file, "there are too many backups with the same time"))
}

/// Deletes one backup, which the user has confirmed.
pub fn delete(backup: &Backup) -> Result<()> {
    let (shelf, name) = shelf_of(backup)?;
    shelf.remove(&name).map_err(|e| Error::at(&backup.file, in_words(&e)))
}

fn shelf_of(backup: &Backup) -> Result<(Tree, String)> {
    let name = backup.file.file_name().and_then(|n| n.to_str()).filter(|n| n.ends_with(".zip"));
    let (Some(name), Some(folder)) = (name, backup.file.parent()) else {
        return Err(Error::at(&backup.file, "this is not a save backup"));
    };
    let shelf = Tree::open(folder).map_err(|e| Error::at(folder, in_words(&e)))?;
    Ok((shelf, name.to_string()))
}
