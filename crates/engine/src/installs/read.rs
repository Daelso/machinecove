//! One GOG installer: what it is, what is in it, and why it cannot be used. Nothing is unpacked except GOG's notes.
//!
//! Everything in an installer is untrusted. What is not understood about a file of the game is a refusal, because the
//! game would miss it without a word. What is only a risk is a [`Concern`].

use super::guarded;
use crate::files::{in_words, is_recent};
use crate::scan::name_of;
use flate2::read::ZlibDecoder;
use inno::Inno;
use inno::entry::file::FileFlags;
use inno::entry::{File as Listed, FileLocation, RegRoot};
use inno::error::InnoError;
use inno::header::HeaderFlags;
use machinecove_core::gog::{
    self, Bits, Choices, Condition, Entry, GameFile, Kind, Language, Notes, SetupComponent, SetupTask, SetupType,
    Wants, When, WindowsPart, shown,
};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

/// Two terabytes, for all files of the game together.
const MOST_BYTES: u64 = 2_000_000_000_000;
/// For everything that is kept about one installer. The largest real ones need a tenth of it.
const MOST_KEPT: usize = 24 * 1024 * 1024;
/// Real installers have a handful, one for each language at most.
const MOST_CONDITIONS: usize = 1_000;
const MOST_CONCERNS: usize = 20;

/// How much may be unpacked to read GOG's notes alone.
const MOST_FOR_NOTES: u64 = 64_000_000;
/// For the unpacker's window while the installer's lists are in memory too.
const MOST_MEMORY: u64 = 180 * 1024 * 1024;
/// GOG's notes have a few thousand bytes. Longer ones are not believed anyway.
const LARGEST_NOTES: u64 = (1 << 20) + 1;
const MOST_SCRIPTS: usize = 10;

/// Why an installer cannot be used, or not yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotGog,
    /// The parts beside it are RAR files.
    RarParts,
    /// With the reason.
    Unreadable(String),
    /// The name of the part.
    PartMissing(String),
    /// Where.
    Damaged(String),
    Copying,
}

impl Refusal {
    /// The library gave up in a way it should not.
    #[doc(hidden)]
    pub fn panicked() -> Self {
        Self::Unreadable("something in it is damaged".into())
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotGog => {
                f.write_str("This needs installing, and is not from GOG. MachineCove can only unpack GOG's installers.")
            }
            Self::RarParts => f.write_str("This is an older kind of GOG installer that MachineCove cannot unpack."),
            Self::Unreadable(why) => write!(f, "MachineCove cannot read this installer: {why}"),
            Self::PartMissing(name) => write!(f, "A part is missing: {name}. Copy it next to the installer."),
            Self::Damaged(place) => write!(f, "This installer is damaged at {place}. Copy it again."),
            Self::Copying => f.write_str("Still copying"),
        }
    }
}

impl std::error::Error for Refusal {}

/// An installer that cannot be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refused {
    pub why: Refusal,
    /// What GOG's notes in it say, if they could be read all the same.
    pub notes: Option<Box<Notes>>,
}

impl From<Refusal> for Refused {
    fn from(why: Refusal) -> Self {
        Self { why, notes: None }
    }
}

/// Why a game may not start after it was unpacked. All texts are safe to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Concern {
    /// Something that comes with the game for Windows, and that Proton does not bring.
    WindowsPart(String),
    /// A program that the installer would run.
    Program(String),
    /// Files that belong outside the game's folder, with the first of them.
    Files {
        first: String,
        count: usize,
    },
    Registry,
    /// GOG's own script does more than name the folder of the saves, or it is not known what it does.
    Script,
    /// There are more parts of Windows or programs than are listed.
    More,
}

impl fmt::Display for Concern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The folders of Windows have names in the installer that say nothing to a player.
        let name = |path: &str| path.rsplit(['\\', '/']).next().unwrap_or(path).to_string();
        match self {
            Self::WindowsPart(name) => write!(f, "It comes with {name}, which MachineCove does not install"),
            Self::Program(name) => write!(f, "Its installer would run {name}"),
            Self::Files { first, count: 1 } => {
                write!(f, "A file belongs in another folder of Windows: {}", name(first))
            }
            Self::Files { first, count } => {
                write!(f, "{count} files belong in other folders of Windows, such as {}", name(first))
            }
            Self::Registry => f.write_str("Its installer would write settings into Windows"),
            Self::Script => f.write_str("Its installer would do more, which MachineCove cannot do"),
            Self::More => f.write_str("And more like these"),
        }
    }
}

/// A file as it was when it was looked at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stamp {
    pub path: PathBuf,
    pub size: u64,
    /// When its contents last changed.
    pub time: SystemTime,
}

impl Stamp {
    pub(super) fn new(path: &Path, file: &Metadata) -> Self {
        Self { path: path.into(), size: file.len(), time: file.modified().unwrap_or(SystemTime::UNIX_EPOCH) }
    }
}

/// An installer that can be used, with everything a page shows about it. Cheap to clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Setup {
    pub exe: PathBuf,
    /// The files beside it that hold its data. Empty if all is in the `.exe`.
    pub slices: Vec<PathBuf>,
    /// The `.exe`, then the slices.
    pub stamp: Vec<Stamp>,
    /// GOG's number for the game or DLC.
    pub id: String,
    pub title: String,
    /// Without the build. May be empty.
    pub version: String,
    /// From the notes, or from the version if there are no notes.
    pub build: Option<String>,
    /// `None` if they are damaged or missing, or if too much would have to be unpacked for them.
    pub notes: Option<Notes>,
    /// GOG's codes of the languages that files are for. Empty if no file names one.
    pub languages: Vec<String>,
    /// Whether the files differ between these languages.
    pub asks_language: bool,
    pub has_64: bool,
    pub concerns: Vec<Concern>,
    /// What the installer would set up and Proton brings itself.
    pub brings: Vec<&'static str>,
    /// The `.exe` and its slices together.
    pub installer_bytes: u64,
    known: Arc<Known>,
}

/// What to unpack for one choice of language and bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Contents {
    /// In the order of the installer.
    pub files: Vec<Item>,
    /// Folders to make that hold none of the files.
    pub folders: Vec<String>,
}

/// One file of the game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    /// Below the game's folder, with `/` between its parts, and safe.
    pub path: String,
    pub size: u64,
    /// For a file in parts its MD5, in small letters. For a whole one the checksum that the library compares itself.
    /// Either way it is the same only for the same contents.
    pub checksum: String,
    pub stored: Stored,
}

/// Where a file is in the installer. Entries are counted as in [`Inno::file_entries`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    /// As it is.
    Whole { entry: usize },
    /// Cut into parts that follow each other. Each is compressed once more, with zlib.
    InParts(Vec<Part>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub entry: usize,
    /// After unpacking it.
    pub size: u64,
}

impl Setup {
    /// What is unpacked for this choice. An error if nothing is, or if two files would get the same name.
    pub fn files(&self, wants: &Wants) -> Result<Contents, Refusal> {
        self.known.files(wants)
    }

    /// The size of all these files, or 0 if there are none.
    pub fn bytes(&self, wants: &Wants) -> u64 {
        self.files(wants).map_or(0, |contents| contents.files.iter().map(|file| file.size).sum())
    }

    /// Whether nothing in it is only for other languages. This is GOG's code of one.
    pub fn has_language(&self, code: &str) -> bool {
        self.languages.is_empty() || self.languages.iter().any(|known| known == code)
    }

    /// Whether nothing in it is only for other programs than those with these bits, or something else is for them.
    pub fn has_bits(&self, bits: Bits) -> bool {
        self.known.has_bits(bits)
    }

    /// What is taken: 64 if there are any.
    pub fn bits(&self) -> Bits {
        self.known.bits()
    }
}

/// Everything that is kept of an installer once it was read.
#[derive(Debug, PartialEq, Eq)]
struct Known {
    id: String,
    title: String,
    version: String,
    build: Option<String>,
    notes: Option<Notes>,
    languages: Vec<String>,
    asks_language: bool,
    has_64: bool,
    concerns: Vec<Concern>,
    brings: Vec<&'static str>,
    slices: Vec<PathBuf>,
    files: Vec<KnownFile>,
    /// The sizes of the parts of all files, one after the other.
    parts: Vec<u64>,
    /// Folders to make, each with the number of its condition.
    folders: Vec<(String, usize)>,
    /// Many files share one.
    conditions: Vec<Condition>,
    /// About how many bytes all this takes.
    weight: usize,
}

#[derive(Debug, PartialEq, Eq)]
struct KnownFile {
    path: String,
    size: u64,
    checksum: String,
    condition: usize,
    /// Its first entry in the installer.
    entry: usize,
    /// Where its parts begin in [`Known::parts`], and how many it has. None if it is stored whole.
    parts: Option<(usize, usize)>,
}

impl Known {
    fn bits(&self) -> Bits {
        if self.has_64 { Bits::B64 } else { Bits::B32 }
    }

    fn has_bits(&self, bits: Bits) -> bool {
        let used: HashSet<usize> = self.files.iter().map(|file| file.condition).collect();
        let used = used.into_iter().filter_map(|number| self.conditions.get(number));
        let only: Vec<Bits> = used.filter_map(Condition::only_for).collect();
        only.is_empty() || only.contains(&bits)
    }

    fn files(&self, wants: &Wants) -> Result<Contents, Refusal> {
        let met: Vec<bool> = self.conditions.iter().map(|condition| condition.meets(wants)).collect();
        let is_met = |condition: usize| met.get(condition).copied().unwrap_or(false);
        let files: Vec<&KnownFile> = self.files.iter().filter(|file| is_met(file.condition)).collect();
        if files.is_empty() {
            return Err(Refusal::Unreadable(format!("it has no files for {}", shown(&wants.language))));
        }
        let folders: Vec<String> =
            self.folders.iter().filter(|(_, condition)| is_met(*condition)).map(|(path, _)| path.clone()).collect();
        let named = files.iter().map(|file| GameFile {
            path: file.path.clone(),
            size: file.size,
            checksum: file.checksum.clone(),
        });
        let layout = gog::arrange(named.collect(), &folders).map_err(unreadable)?;
        let items = files.into_iter().zip(layout.files).filter_map(|(file, path)| {
            Some(Item { path: path?, size: file.size, checksum: file.checksum.clone(), stored: self.stored(file) })
        });
        Ok(Contents { files: items.collect(), folders: layout.folders })
    }

    fn stored(&self, file: &KnownFile) -> Stored {
        let Some((first, count)) = file.parts else { return Stored::Whole { entry: file.entry } };
        let sizes = self.parts.iter().skip(first).take(count);
        Stored::InParts((file.entry..).zip(sizes).map(|(entry, size)| Part { entry, size: *size }).collect())
    }
}

/// Installers that were read before, so that a scan does not read them again.
///
/// Only one installer is read at a time, because each can take a lot of memory.
#[derive(Debug, Default)]
pub struct Memory(Mutex<VecDeque<Remembered>>);

#[derive(Debug)]
struct Remembered {
    /// The `.exe`, then the slices.
    stamp: Vec<Stamp>,
    known: Arc<Known>,
}

impl Memory {
    const MOST: usize = 100;
    const MOST_BYTES: usize = 32 * 1024 * 1024;

    /// How many installers are remembered.
    pub fn count(&self) -> usize {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).len()
    }
}

fn remember(all: &mut VecDeque<Remembered>, stamp: Vec<Stamp>, known: Arc<Known>) {
    all.push_back(Remembered { stamp, known });
    let mut weight: usize = all.iter().map(|one| one.known.weight).sum();
    while all.len() > Memory::MOST || weight > Memory::MOST_BYTES {
        let Some(oldest) = all.pop_front() else { break };
        weight -= oldest.known.weight;
    }
}

/// Looks at an installer. `settle` is how long its files must not have changed; zero turns that off.
pub fn read(exe: &Path, settle: Duration, memory: &Memory) -> Result<Setup, Refusal> {
    read_or_notes(exe, settle, memory).map_err(|refused| refused.why)
}

/// The same, for whoever also wants to know what it is that cannot be used.
pub(crate) fn read_or_notes(exe: &Path, settle: Duration, memory: &Memory) -> Result<Setup, Refused> {
    let mut memory = memory.0.lock().unwrap_or_else(PoisonError::into_inner);
    let failed = |e: io::Error| Refusal::Unreadable(in_words(&e));
    // Opening something else than a file, such as a pipe, could wait for ever.
    if !fs::metadata(exe).map_err(failed)?.is_file() {
        return Err(Refusal::Unreadable("it is not a file".into()).into());
    }
    let file = File::open(exe).map_err(failed)?;
    let about = file.metadata().map_err(failed)?;
    if is_recent(&about, settle) {
        return Err(Refusal::Copying.into());
    }
    let first = Stamp::new(exe, &about);

    if let Some(at) = memory.iter().position(|one| one.stamp.first() == Some(&first)) {
        let slices = memory.get(at).map(|one| one.known.slices.clone()).unwrap_or_default();
        let stamp = stamps(&first, &slices, settle)?;
        if let Some(one) = memory.get(at).filter(|one| one.stamp == stamp) {
            no_rar_beside(exe, &slices)?;
            return Ok(setup(stamp, one.known.clone()));
        }
    }
    memory.retain(|one| one.stamp.first().is_none_or(|stamp| stamp.path != exe));

    let (stamp, known, may_be_renamed) =
        guarded(|| look(file, first, settle)).unwrap_or_else(|| Err(Refusal::panicked().into()))?;
    let known = Arc::new(known);
    // If its slices may have two names, only the library can say which ones it would read now.
    if !may_be_renamed {
        remember(&mut memory, stamp.clone(), known.clone());
    }
    Ok(setup(stamp, known))
}

fn setup(stamp: Vec<Stamp>, known: Arc<Known>) -> Setup {
    Setup {
        exe: stamp.first().map(|s| s.path.clone()).unwrap_or_default(),
        slices: known.slices.clone(),
        installer_bytes: stamp.iter().fold(0, |sum, s| sum.saturating_add(s.size)),
        stamp,
        id: known.id.clone(),
        title: known.title.clone(),
        version: known.version.clone(),
        build: known.build.clone(),
        notes: known.notes.clone(),
        languages: known.languages.clone(),
        asks_language: known.asks_language,
        has_64: known.has_64,
        concerns: known.concerns.clone(),
        brings: known.brings.clone(),
        known,
    }
}

// ---- the files

/// Looks whether every slice is there and settled.
fn stamps(exe: &Stamp, slices: &[PathBuf], settle: Duration) -> Result<Vec<Stamp>, Refusal> {
    let mut all = vec![exe.clone()];
    let (mut missing, mut copying) = (None, false);
    for path in slices {
        match fs::metadata(path) {
            Ok(about) if about.is_file() => {
                copying |= is_recent(&about, settle);
                all.push(Stamp::new(path, &about));
            }
            _ => {
                copying |= is_arriving(path);
                missing = missing.or(Some(path));
            }
        }
    }
    match missing {
        // A missing part is probably on its way while others are arriving.
        _ if copying => Err(Refusal::Copying),
        Some(path) => Err(Refusal::PartMissing(shown(&name_of(path)))),
        None => Ok(all),
    }
}

/// Whether an unfinished copy lies beside its place, under the names that copying programs use.
fn is_arriving(path: &Path) -> bool {
    ["filepart", "crdownload", "!qb", "aria2"].iter().any(|ending| with_ending(path, ending).is_file())
}

fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".");
    name.push(ending);
    name.into()
}

/// The first bytes of a file, fewer if it is shorter.
fn start_of(path: &Path) -> io::Result<Vec<u8>> {
    let mut start = Vec::new();
    File::open(path)?.take(16).read_to_end(&mut start)?;
    Ok(start)
}

fn is_rar(start: &[u8]) -> bool {
    start.starts_with(b"Rar!\x1a\x07")
}

/// Older installers of GOG hold only themselves, and have the game in RAR files under the names of slices.
fn no_rar_beside(exe: &Path, slices: &[PathBuf]) -> Result<(), Refusal> {
    if !slices.is_empty() {
        return Ok(());
    }
    let stem = exe.file_stem().unwrap_or_default();
    for ending in [".bin", "-0.bin", "-1.bin", "-1a.bin"] {
        let mut name = stem.to_owned();
        name.push(ending);
        let path = exe.with_file_name(name);
        if path.is_file() && start_of(&path).is_ok_and(|start| is_rar(&start)) {
            return Err(Refusal::RarParts);
        }
    }
    Ok(())
}

/// Whether a slice is one, and as long as it says itself.
fn check_slice(stamp: &Stamp) -> Result<(), Refusal> {
    let start = start_of(&stamp.path).map_err(|e| Refusal::Unreadable(in_words(&e)))?;
    if is_rar(&start) {
        return Err(Refusal::RarParts);
    }
    let number = |bytes: Option<&[u8]>| {
        bytes.map(|bytes| bytes.iter().rev().fold(0_u64, |number, byte| number << 8 | u64::from(*byte)))
    };
    let size = match start.get(..8) {
        Some(b"idska16\x1a" | b"idska32\x1a") => number(start.get(8..12)),
        Some(b"idskb32\x1a") => number(start.get(8..16)),
        _ => None,
    };
    if size.is_none_or(|size| size > stamp.size) {
        return Err(Refusal::Damaged(shown(&name_of(&stamp.path))));
    }
    Ok(())
}

// ---- the installer itself

type Opened = Inno<BufReader<File>>;

fn unreadable(why: impl fmt::Display) -> Refusal {
    Refusal::Unreadable(why.to_string())
}

/// Reads the whole header. Also says whether its slices may go by another name.
fn look(file: File, exe: Stamp, settle: Duration) -> Result<(Vec<Stamp>, Known, bool), Refused> {
    let damaged = || Refusal::Damaged(shown(&name_of(&exe.path)));
    let inno = Inno::new(BufReader::new(file)).map_err(|e| why_not(e, damaged()))?;
    let mut inno = inno.located_at(&exe.path);

    let header = inno.header();
    let id = header.app_id().unwrap_or_default();
    let is_gog = header.app_publisher().is_some_and(|name| name.trim().eq_ignore_ascii_case("GOG.com"));
    if !is_gog || !(1..=20).contains(&id.len()) || !id.chars().all(|c| c.is_ascii_digit()) {
        return Err(Refusal::NotGog.into());
    }
    if header.flags.contains(HeaderFlags::PASSWORD) {
        return Err(Refusal::Unreadable("it needs a password".into()).into());
    }
    if u64::try_from(inno.setup_loader().minimum_setup_exe_size()).is_ok_and(|size| size > exe.size) {
        return Err(damaged().into());
    }

    let slices = inno.slice_paths();
    let stamp = stamps(&exe, &slices, settle)?;
    stamp.iter().skip(1).try_for_each(check_slice)?;
    no_rar_beside(&exe.path, &slices)?;
    if !slices.is_empty() && inno.file_locations().iter().any(|l| l.chunk().last_slice() as usize >= slices.len()) {
        return Err(Refusal::Unreadable("it needs too many files beside it".into()).into());
    }

    let may_be_renamed = !slices.is_empty() && header.base_filename().is_some();
    // First, because unpacking can take much memory, and so can what is kept.
    let from_gog = from_gog(&mut inno);
    let notes = from_gog.notes.clone().map(Box::new);
    let refused = |why| Refused { why, notes: notes.clone() };
    let known = Collector::new(&inno, damaged()).known(slices, from_gog).map_err(refused)?;
    // The names are compared in the memory that this frees.
    drop(inno);
    let language = known.languages.first().cloned().unwrap_or_default();
    known.files(&Wants { language, bits: known.bits() }).map_err(refused)?;
    Ok((stamp, known, may_be_renamed))
}

fn why_not(error: InnoError, damaged: Refusal) -> Refusal {
    match error {
        InnoError::NotInnoFile => Refusal::NotGog,
        InnoError::PasswordRequired | InnoError::Encrypted => Refusal::Unreadable("it needs a password".into()),
        InnoError::ChecksumMismatch { .. } | InnoError::UnexpectedExtraData(_) => damaged,
        InnoError::Io(e) if e.kind() == io::ErrorKind::UnexpectedEof => damaged,
        InnoError::Io(e) if e.get_ref().is_some_and(|inner| inner.is::<InnoError>()) => damaged,
        InnoError::Io(e) => Refusal::Unreadable(shown(&in_words(&e))),
        other => Refusal::Unreadable(shown(&other.to_string())),
    }
}

fn entry(file: &Listed) -> Entry<'_> {
    Entry {
        destination: file.destination().map(|path| path.as_str()),
        before: file.condition().before_install(),
        after: file.condition().after_install(),
        has_contents: file.location() != u32::MAX,
    }
}

/// How many entries belong to the file that begins with this one.
fn parts_from(file: &Listed) -> Option<gog::Part> {
    file.condition().before_install().and_then(gog::part)
}

// ---- GOG's notes

/// What GOG's own files in the installer say.
struct FromGog {
    notes: Option<Notes>,
    /// Whether a script does more than name the folder of the saves, or may do so.
    script: bool,
}

/// Reads GOG's notes, if little has to be unpacked for them.
fn from_gog(inno: &mut Opened) -> FromGog {
    let id = inno.header().app_id().unwrap_or_default().to_owned();
    let info_name = format!("goggame-{id}.info");
    let (mut info, mut scripts) = (None, Vec::new());
    for (index, file) in inno.file_entries().iter().enumerate() {
        let entry = entry(file);
        let says_so = [entry.destination, entry.before].into_iter().flatten().any(|text| {
            let small = text.to_ascii_lowercase();
            small.contains("goggame-")
        });
        // Only paths at the top of the game's folder, which have no slash.
        let Some(Ok(Kind::Game(path))) = says_so.then(|| gog::kind(&entry)) else { continue };
        let path = path.to_ascii_lowercase();
        let count = parts_from(file).map(|part| part.count);
        let place = NotesPlace { first: index, count };
        if path == info_name && info.is_none() {
            info = Some(place);
        } else if path.starts_with("goggame-") && path.ends_with(".script") && !path.contains('/') {
            scripts.push(place);
        }
    }

    let too_many = scripts.len() > MOST_SCRIPTS;
    scripts.truncate(MOST_SCRIPTS);
    let has_scripts = !scripts.is_empty();
    let places: Vec<NotesPlace> = info.into_iter().chain(scripts).collect();
    let mut texts = unpacked(inno, &places).into_iter();
    let notes = info.and(texts.next()).flatten().and_then(|text| gog::notes(&text));
    let script = has_scripts && (too_many || texts.any(|text| text.is_none_or(|text| gog::script_needs_more(&text))));
    FromGog { notes: notes.filter(|notes| notes.game_id == id), script }
}

/// The entries of one of GOG's files.
#[derive(Clone, Copy)]
struct NotesPlace {
    first: usize,
    /// How many parts it has. None if it is stored whole.
    count: Option<usize>,
}

impl NotesPlace {
    fn has(&self, index: usize) -> bool {
        index >= self.first && index - self.first < self.count.unwrap_or(1)
    }
}

/// The contents of these files, each `None` if it is damaged or too long. All are if they would take too much.
fn unpacked(inno: &mut Opened, places: &[NotesPlace]) -> Vec<Option<Vec<u8>>> {
    let mut texts: Vec<Option<Vec<u8>>> = places.iter().map(|_| Some(Vec::new())).collect();
    if !is_little(inno, places) {
        return places.iter().map(|_| None).collect();
    }
    let mut files = inno.streaming_files(|entry| places.iter().any(|place| place.has(entry.index())));
    while let Some(next) = files.next() {
        // An entry that cannot be opened does not say which one it was.
        let Ok((entry, reader)) = next else { return places.iter().map(|_| None).collect() };
        for (place, text) in places.iter().zip(&mut texts).filter(|(place, _)| place.has(entry.index())) {
            let Some(so_far) = text else { continue };
            let room = LARGEST_NOTES.saturating_sub(so_far.len() as u64);
            let read = match place.count {
                Some(_) => ZlibDecoder::new(reader).take(room).read_to_end(so_far),
                None => reader.take(room).read_to_end(so_far),
            };
            if read.is_err() || so_far.len() as u64 >= LARGEST_NOTES {
                *text = None;
            }
            break;
        }
    }
    texts
}

/// Whether reading these files alone unpacks only a little. To reach a file, everything before it in its chunk has to
/// be unpacked.
fn is_little(inno: &Opened, places: &[NotesPlace]) -> bool {
    let (mut all, mut largest_window) = (0_u64, 0);
    let mut chunk = None;
    let mut position = 0;
    for (index, file) in inno.file_entries().iter().enumerate() {
        let location = inno.file_locations().get(file.location() as usize);
        let Some(location) = location.filter(|_| places.iter().any(|place| place.has(index))) else { continue };
        let (begin, size) = (location.file().offset(), location.file().size());
        if chunk != Some(location.chunk()) || begin < position {
            (chunk, position) = (Some(location.chunk()), 0);
        }
        let end = begin.saturating_add(size);
        all = all.saturating_add(end - position);
        position = end;
        if location.chunk().is_compressed() {
            largest_window = end.max(largest_window);
        }
        if all > MOST_FOR_NOTES {
            return false;
        }
    }
    // It grows by doubling.
    largest_window.next_power_of_two().saturating_add(inno.memory()) <= MOST_MEMORY
}

// ---- everything else

/// Goes through the lists of an installer once, and keeps what is needed later.
struct Collector<'a> {
    inno: &'a Opened,
    /// What to say if something about the installer as a whole does not fit together.
    damaged: Refusal,
    choices: Choices,
    conditions: Vec<Condition>,
    /// The number of each condition by its fields.
    numbers: HashMap<(&'a str, &'a str, &'a str, &'a str, bool), usize>,
    files: Vec<KnownFile>,
    parts: Vec<u64>,
    folders: Vec<(String, usize)>,
    elsewhere: Option<(String, usize)>,
    windows_parts: Vec<String>,
    programs: Vec<String>,
    registry: bool,
    brings: Vec<&'static str>,
    bytes: u64,
    weight: usize,
}

/// The rest of a file whose first part was seen.
struct Rest {
    /// How many parts are still to come.
    count: usize,
    /// Its place in [`Collector::files`]. None if it is not a file of the game.
    file: Option<usize>,
}

impl<'a> Collector<'a> {
    fn new(inno: &'a Opened, damaged: Refusal) -> Self {
        Self {
            inno,
            damaged,
            choices: choices(inno),
            conditions: Vec::new(),
            numbers: HashMap::new(),
            files: Vec::new(),
            parts: Vec::new(),
            folders: Vec::new(),
            elsewhere: None,
            windows_parts: Vec::new(),
            programs: Vec::new(),
            registry: false,
            brings: Vec::new(),
            bytes: 0,
            weight: 0,
        }
    }

    fn known(mut self, slices: Vec<PathBuf>, from_gog: FromGog) -> Result<Known, Refusal> {
        self.look_at_files()?;
        self.look_at_folders()?;
        self.look_at_programs();
        self.look_at_registry();

        let header = self.inno.header();
        let id = header.app_id().unwrap_or_default().to_owned();
        let (version, build) = version_and_build(header.app_version().unwrap_or_default());
        let notes = from_gog.notes;
        let own = gog::tidy_name(header.app_name().unwrap_or_default());
        let title = [notes.as_ref().map(|notes| notes.name.clone()), Some(own)]
            .into_iter()
            .flatten()
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| format!("GOG game {id}"));
        let languages = self.languages();
        Ok(Known {
            id,
            title,
            version,
            // The notes also know if there is none.
            build: notes.as_ref().map_or(build, |notes| notes.build.as_deref().map(shown)),
            notes,
            asks_language: self.differs_between(&languages),
            languages: languages.into_iter().map(Into::into).collect(),
            has_64: self.has_64(),
            concerns: self.concerns(from_gog.script),
            brings: self.brings,
            slices,
            files: self.files,
            parts: self.parts,
            folders: self.folders,
            conditions: self.conditions,
            weight: self.weight,
        })
    }

    fn look_at_files(&mut self) -> Result<(), Refusal> {
        let mut rest = Rest { count: 0, file: None };
        for (index, file) in self.inno.file_entries().iter().enumerate() {
            let kind = gog::kind(&entry(file)).map_err(unreadable)?;
            if (kind == Kind::NextPart) != (rest.count > 0) {
                return Err(self.damaged_at(rest.file));
            }
            if kind == Kind::NextPart {
                rest.count -= 1;
                if let Some(at) = rest.file {
                    self.add_part(at, file)?;
                }
                continue;
            }
            let start = parts_from(file);
            rest = Rest { count: start.as_ref().map_or(0, |part| part.count - 1), file: None };
            match kind {
                Kind::Game(path) => rest.file = self.add_file(path, index, file, start)?,
                Kind::WindowsPart(path) => self.add_windows_part(&path),
                Kind::Elsewhere(name) => self.add_elsewhere(name),
                Kind::Own | Kind::NextPart => {}
            }
        }
        if rest.count > 0 { Err(self.damaged_at(rest.file)) } else { Ok(()) }
    }

    fn damaged_at(&self, file: Option<usize>) -> Refusal {
        let file = file.and_then(|at| self.files.get(at));
        file.map_or_else(|| self.damaged.clone(), |file| Refusal::Damaged(shown(&file.path)))
    }

    /// Its place in the list, or `None` if it is not installed at all.
    fn add_file(
        &mut self,
        path: String,
        index: usize,
        file: &'a Listed,
        start: Option<gog::Part>,
    ) -> Result<Option<usize>, Refusal> {
        // For parts, these flags are about the packed file in the temporary folder.
        if start.is_none() {
            if file.flags().intersects(FileFlags::DOWNLOAD | FileFlags::EXTRACT_ARCHIVE) {
                return Err(Refusal::Unreadable(format!("it has a file that comes from elsewhere: {}", shown(&path))));
            }
            // The usual way leaves no such file. What a script does with it is not known.
            let gone = FileFlags::DONT_COPY | FileFlags::DELETE_AFTER_INSTALL | FileFlags::ONLY_IF_DEST_FILE_EXISTS;
            if file.flags().intersects(gone) {
                self.add_elsewhere(shown(file.destination().map_or(&path, |path| path.as_str())));
                return Ok(None);
            }
            self.registry |= file.flags().intersects(FileFlags::REGISTER_SERVER | FileFlags::REGISTER_TYPE_LIB);
        }
        let condition = self.condition(file.condition(), file.windows().allows_nt(10, 0))?;
        let location = self.location(file, &path)?;
        let known = KnownFile {
            condition,
            entry: index,
            size: if start.is_some() { 0 } else { location.file().size() },
            parts: start.as_ref().map(|_| (self.parts.len(), 0)),
            checksum: start.map_or_else(|| location.file().checksum().to_string(), |part| part.md5),
            path,
        };
        self.count_bytes(known.size)?;
        self.weigh(size_of::<KnownFile>() + known.path.len() + known.checksum.len())?;
        let (at, in_parts) = (self.files.len(), known.parts.is_some());
        self.files.push(known);
        if in_parts {
            self.add_part(at, file)?;
        }
        Ok(Some(at))
    }

    fn add_part(&mut self, at: usize, file: &'a Listed) -> Result<(), Refusal> {
        let condition = self.condition(file.condition(), file.windows().allows_nt(10, 0))?;
        let size = file.condition().after_install().and_then(gog::size);
        let damaged = self.damaged_at(Some(at));
        let Some((size, known)) = size.zip(self.files.get(at)) else { return Err(damaged) };
        let location = self.location(file, &known.path)?;
        // Of the sizes, only one can be right.
        if self.conditions.get(condition) != self.conditions.get(known.condition)
            || location.file().size() != size.packed
        {
            return Err(damaged);
        }
        // This also keeps the sum below from overflowing.
        self.count_bytes(size.unpacked)?;
        self.weigh(size_of::<u64>())?;
        self.parts.push(size.unpacked);
        if let Some(known) = self.files.get_mut(at) {
            known.size += size.unpacked;
            known.parts = known.parts.map(|(first, count)| (first, count + 1));
        }
        Ok(())
    }

    fn location(&self, file: &Listed, path: &str) -> Result<&'a FileLocation, Refusal> {
        let location = self.inno.file_locations().get(file.location() as usize);
        let location = location.ok_or_else(|| Refusal::Damaged(shown(path)))?;
        if location.chunk().is_encrypted() {
            return Err(Refusal::Unreadable("it needs a password".into()));
        }
        Ok(location)
    }

    fn count_bytes(&mut self, size: u64) -> Result<(), Refusal> {
        self.bytes = self.bytes.saturating_add(size);
        if self.bytes > MOST_BYTES { Err(Refusal::Unreadable("the game is too large".into())) } else { Ok(()) }
    }

    fn weigh(&mut self, bytes: usize) -> Result<(), Refusal> {
        self.weight += bytes;
        if self.weight > MOST_KEPT { Err(Refusal::Unreadable("it has too many files".into())) } else { Ok(()) }
    }

    /// The number of the condition of a file or folder of the game. An error if it is not understood.
    fn condition(&mut self, when: &'a inno::entry::Condition, windows_10: bool) -> Result<usize, Refusal> {
        let [check, languages, components, tasks] =
            [when.check(), when.languages(), when.as_str(), when.tasks()].map(Option::unwrap_or_default);
        let key = (check, languages, components, tasks, windows_10);
        if let Some(number) = self.numbers.get(&key) {
            return Ok(*number);
        }
        if self.conditions.len() >= MOST_CONDITIONS {
            return Err(Refusal::Unreadable("it has too many different conditions".into()));
        }
        let when = When { check, languages, components, tasks, other_windows: !windows_10 };
        self.conditions.push(self.choices.condition(&when).map_err(unreadable)?);
        self.numbers.insert(key, self.conditions.len() - 1);
        Ok(self.conditions.len() - 1)
    }

    fn look_at_folders(&mut self) -> Result<(), Refusal> {
        for folder in self.inno.directories() {
            let Some(name) = folder.name() else { continue };
            let Some(path) = gog::folder(name.as_str()).map_err(unreadable)? else { continue };
            let condition = self.condition(folder.condition(), folder.windows().allows_nt(10, 0))?;
            self.weigh(size_of::<(String, usize)>() + path.len())?;
            self.folders.push((path, condition));
        }
        Ok(())
    }

    // ---- what may be missing. The library does not keep the conditions of programs and registry values, so all count.

    fn look_at_programs(&mut self) {
        for run in self.inno.run_entries() {
            let program = gog::program_run(run.name().map_or("", |name| name.as_str()));
            match program {
                WindowsPart::Proton(name) => self.add_brings(name),
                WindowsPart::Own => {}
                WindowsPart::Missing(name) if self.windows_parts.contains(&name) => {}
                WindowsPart::Missing(name) => add_name(&mut self.programs, name),
            }
        }
        // Settings files are written in all kinds of places.
        for ini in self.inno.ini_entries() {
            self.add_elsewhere(shown(ini.file_path().as_str()));
        }
    }

    fn look_at_registry(&mut self) {
        let is_gogs = |key: &str| {
            let key = key.to_ascii_lowercase();
            let rest = key.strip_prefix("software\\").map(|rest| rest.strip_prefix("wow6432node\\").unwrap_or(rest));
            rest.is_some_and(|rest| rest.split('\\').next() == Some("gog.com"))
        };
        self.registry |= self.inno.registry_entries().iter().any(|entry| {
            !matches!(entry.registry_root(), RegRoot::HKeyLocalMachine | RegRoot::HKeyCurrentUser)
                || !entry.key().is_some_and(is_gogs)
        });
    }

    fn add_windows_part(&mut self, path: &str) {
        match gog::windows_part(path) {
            WindowsPart::Proton(name) => self.add_brings(name),
            WindowsPart::Own => {}
            WindowsPart::Missing(name) => add_name(&mut self.windows_parts, name),
        }
    }

    fn add_brings(&mut self, name: &'static str) {
        if !self.brings.contains(&name) {
            self.brings.push(name);
        }
    }

    fn add_elsewhere(&mut self, name: String) {
        self.elsewhere.get_or_insert((name, 0)).1 += 1;
    }

    fn concerns(&mut self, script: bool) -> Vec<Concern> {
        let parts = std::mem::take(&mut self.windows_parts).into_iter().map(Concern::WindowsPart);
        let programs = std::mem::take(&mut self.programs).into_iter().map(Concern::Program);
        let mut concerns: Vec<Concern> = parts.chain(programs).collect();
        if concerns.len() > MOST_CONCERNS {
            concerns.truncate(MOST_CONCERNS);
            concerns.push(Concern::More);
        }
        concerns.extend(self.elsewhere.take().map(|(first, count)| Concern::Files { first, count }));
        concerns.extend(self.registry.then_some(Concern::Registry));
        concerns.extend(script.then_some(Concern::Script));
        concerns
    }

    // ---- languages and bits

    /// The conditions that files have, each once.
    fn used(&self) -> impl Iterator<Item = &Condition> {
        let used: HashSet<usize> = self.files.iter().map(|file| file.condition).collect();
        self.conditions.iter().enumerate().filter(move |(number, _)| used.contains(number)).map(|(_, one)| one)
    }

    /// Those that files are for: first in the installer's order, then as they come.
    fn languages(&self) -> Vec<&'static str> {
        let mut named: Vec<&'static str> = Vec::new();
        for code in self.used().flat_map(Condition::languages) {
            if !named.contains(&code) {
                named.push(code);
            }
        }
        let numbers = self.inno.languages().iter().map(|language| language.id());
        let order: Vec<_> = numbers.filter_map(Language::numbered).map(|language| language.code).collect();
        named.sort_by_key(|code| order.iter().position(|one| one == code).unwrap_or(usize::MAX));
        named
    }

    fn differs_between(&self, languages: &[&str]) -> bool {
        self.used().any(|condition| {
            [Bits::B32, Bits::B64].into_iter().any(|bits| {
                let mut met = languages.iter().map(|code| condition.meets(&Wants { language: (*code).into(), bits }));
                let first = met.next();
                met.any(|one| Some(one) != first)
            })
        })
    }

    /// False if something is only for 32 bits and nothing takes its place for 64.
    fn has_64(&self) -> bool {
        let only: Vec<Bits> = self.used().filter_map(Condition::only_for).collect();
        only.contains(&Bits::B64) || !only.contains(&Bits::B32)
    }
}

/// Keeps a name once. One more than are shown is enough to know that there are more.
fn add_name(names: &mut Vec<String>, name: String) {
    if names.len() <= MOST_CONCERNS && !names.contains(&name) {
        names.push(name);
    }
}

fn choices(inno: &Opened) -> Choices {
    let is_set = |field: Option<&str>| field.is_some_and(|text| !text.trim().is_empty());
    let languages: Vec<(&str, u32)> = inno.languages().iter().map(|one| (one.name(), one.id())).collect();
    let types: Vec<SetupType> = inno
        .type_entries()
        .iter()
        .map(|one| SetupType {
            name: one.name().unwrap_or_default(),
            unclear: is_set(one.check()) || is_set(one.languages()),
        })
        .collect();
    let components: Vec<SetupComponent> = inno
        .components()
        .iter()
        .map(|one| SetupComponent {
            name: one.name().unwrap_or_default(),
            types: one.types().unwrap_or_default(),
            unclear: is_set(one.check_once()) || is_set(one.languages()) || is_exclusive(one.flags().iter_names()),
        })
        .collect();
    let tasks: Vec<SetupTask> = inno
        .tasks()
        .iter()
        .map(|one| SetupTask {
            name: one.name().unwrap_or_default(),
            components: one.components().unwrap_or_default(),
            ticked: !one.flags().iter_names().any(|(name, _)| name == "UNCHECKED"),
            unclear: is_set(one.check()) || is_set(one.languages()) || is_exclusive(one.flags().iter_names()),
        })
        .collect();
    Choices::new(&languages, &types, &components, &tasks)
}

/// The library does not name the types of these flags outside itself.
fn is_exclusive<T>(mut flags: impl Iterator<Item = (&'static str, T)>) -> bool {
    flags.any(|(name, _)| name == "EXCLUSIVE")
}

/// GOG writes `1.4.14.[59830683720614203]`.
fn version_and_build(text: &str) -> (String, Option<String>) {
    let split = text.trim().strip_suffix(']').and_then(|start| start.rsplit_once('['));
    let build = split.filter(|(_, build)| !build.is_empty() && build.chars().all(|c| c.is_ascii_digit()));
    match build {
        Some((version, build)) => (shown(version.trim_end_matches(['.', ' '])), Some(shown(build))),
        None => (shown(text.trim()), None),
    }
}
