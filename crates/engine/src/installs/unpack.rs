//! Unpacking the files of one installer into a folder. Everything in the installer is untrusted.
//!
//! Two threads work side by side. The guarded one calls the library and sends what it reads in pieces. The one that
//! asked for the work takes them, compares them with what was promised, writes them, and talks to the [`Watch`]. So
//! a panic of the library is contained, one of the watcher is not, and the watcher need not be shared between threads.
//! At most [`WAITING`] pieces wait between the two. Whichever way the second one ends, that ends the first one too.

use super::read::{Contents, Item, Refusal, Setup, Stamp, Stored};
use super::{Step, Watch, guarded_beside};
use crate::Error;
use crate::files::in_words;
use crate::scan::name_of;
use crate::tree::Tree;
use flate2::read::ZlibDecoder;
use inno::Inno;
use inno::entry::FileLocation;
use inno::error::InnoError;
use machinecove_core::gog::shown;
use md5::Md5;
use rustix::fs::OFlags;
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufReader, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::time::Duration;

/// How much is read and written at a time.
pub(super) const PIECE: usize = 256 * 1024;
/// How many pieces may wait to be written.
const WAITING: usize = 8;
/// How long the watcher hears nothing while no piece arrives.
const PATIENCE: Duration = Duration::from_millis(100);
/// Files of a game are not private, and nothing in them is run here.
const RIGHTS: u32 = 0o644;

/// The files of an installer, held open from the moment they were compared with what the user was shown.
///
/// Whoever installs opens this first and keeps it to the end. [`Self::open`] compares size and time of the opened files
/// with [`Setup::stamp`], and [`Self::check`] whether the names still lead to these very files.
///
/// The `.exe` is read from the open file. The library opens the slices itself, by their names, so [`unpack`] calls
/// [`Self::check`] before and after. A slice that is swapped and put back in between can do no harm: what comes out
/// has to have the checksums that the open `.exe` names.
pub struct OpenInstaller {
    /// The `.exe`, then the slices.
    files: Vec<(Stamp, File)>,
    slices: Vec<PathBuf>,
}

impl OpenInstaller {
    /// Fails if a file is not as it was when the installer was read.
    pub fn open(setup: &Setup) -> Result<Self, Error> {
        let mut files = Vec::new();
        for stamp in &setup.stamp {
            let failed = |e| unopened(&stamp.path, &e);
            // Without waiting, or a pipe would stop us here for good.
            let flags = OFlags::NONBLOCK.bits().cast_signed();
            let file = OpenOptions::new().read(true).custom_flags(flags).open(&stamp.path).map_err(failed)?;
            let about = file.metadata().map_err(failed)?;
            if !about.is_file() || Stamp::new(&stamp.path, &about) != *stamp {
                return Err(changed(&stamp.path));
            }
            files.push((stamp.clone(), file));
        }
        Ok(Self { files, slices: setup.slices.clone() })
    }

    /// Fails if a name leads to another file than the open one by now, or if a file has another size or time.
    pub fn check(&self) -> Result<(), Error> {
        for (stamp, file) in &self.files {
            let failed = |e| unopened(&stamp.path, &e);
            let there = fs::metadata(&stamp.path).map_err(failed)?;
            let here = file.metadata().map_err(failed)?;
            let is_same = (there.dev(), there.ino()) == (here.dev(), here.ino());
            if !is_same || Stamp::new(&stamp.path, &there) != *stamp {
                return Err(changed(&stamp.path));
            }
        }
        Ok(())
    }

    /// The `.exe`, then the slices. For deleting them, together with [`Tree::is_same`].
    pub fn files(&self) -> impl Iterator<Item = (&Stamp, &File)> {
        self.files.iter().map(|(stamp, file)| (stamp, file))
    }
}

fn changed(path: &Path) -> Error {
    Error::new(format!("The installer changed since you looked at it: {}", shown(&name_of(path))))
}

fn unopened(path: &Path, e: &io::Error) -> Error {
    let name = shown(&name_of(path));
    Error::new(match e.kind() {
        ErrorKind::NotFound => format!("The installer is no longer there: {name}"),
        _ => format!("The installer could not be read: {name}: {}", in_words(e)),
    })
}

/// A file that was unpacked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub path: String,
    pub size: u64,
    /// Of what was written, in small letters. It says nothing about what the drive made of it.
    pub sha256: String,
}

/// How far the work on a whole game is, which may come in several installers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Progress {
    /// Bytes that are written, and bytes in all.
    pub done: u64,
    pub all: u64,
    /// How many files were begun, and how many there are.
    pub file: usize,
    pub files: usize,
}

/// Writes all files and folders into this one, never over anything. `progress` is what is done already. For several
/// installers, call it once for each, with the same folder.
///
/// After an error, or a panic of the watcher, what was written so far is still there. The caller removes it. Nothing is
/// synced to the drive. Use an installer for one call at a time.
pub fn unpack(
    installer: &OpenInstaller,
    contents: &Contents,
    into: &Tree,
    progress: Progress,
    watch: &dyn Watch,
) -> Result<Vec<Kept>, Error> {
    installer.check()?;
    // The library goes through the entries in this order.
    let mut files: Vec<&Item> = contents.files.iter().collect();
    files.sort_by_key(|file| first_entry(file));
    let wanted = wanted(&files)?;

    let create = |path: &str| into.create(path, RIGHTS);
    let writer = Writer { into, create: &create, watch, progress, folders: HashSet::new() };
    let read = |outlet: &Outlet| read_entries(installer, &wanted, outlet);
    match side_by_side(read, writer, &files, &contents.folders) {
        Ok(kept) => installer.check().map(|()| kept),
        // What looks like damage may only be a file that changed meanwhile.
        Err(Failure::Installer(e)) => Err(installer.check().err().unwrap_or(e)),
        Err(Failure::Here(e)) => Err(e),
    }
}

/// Why it ended.
#[derive(Debug)]
enum Failure {
    /// The installer is to blame.
    Installer(Error),
    /// The drive that is written to, or the watcher.
    Here(Error),
}

// ---- between the threads

enum News {
    Piece(Vec<u8>),
    /// The entry was read to its end, and the library has nothing against it.
    End,
    Failed(Trouble),
}

enum Trouble {
    Read(io::Error),
    /// The library would take other files than those that are open.
    OtherSlices,
}

impl From<io::Error> for Trouble {
    fn from(e: io::Error) -> Self {
        Self::Read(e)
    }
}

impl From<InnoError> for Trouble {
    fn from(e: InnoError) -> Self {
        Self::Read(match e {
            InnoError::Io(e) => e,
            other => io::Error::new(ErrorKind::InvalidData, other),
        })
    }
}

/// The reader's end.
struct Outlet<'a> {
    news: SyncSender<News>,
    /// Set when nobody wants to hear more.
    stop: &'a AtomicBool,
}

impl Outlet<'_> {
    /// Waits while too many pieces are on their way. Fails at once if nobody takes them any more.
    fn send(&self, news: News) -> io::Result<()> {
        self.news.send(news).map_err(|_| stopped())
    }
}

/// The writer's end. The reader ends soon after this is dropped, wherever it is: `stop` ends its work inside the
/// library, and the closed channel its waiting.
struct Inlet<'a> {
    news: Receiver<News>,
    stop: &'a AtomicBool,
}

impl Drop for Inlet<'_> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn side_by_side(
    read: impl FnOnce(&Outlet) -> Result<(), Trouble> + Send,
    writer: Writer,
    files: &[&Item],
    folders: &[String],
) -> Result<Vec<Kept>, Failure> {
    let stop = AtomicBool::new(false);
    let (sender, receiver) = sync_channel(WAITING);
    let outlet = Outlet { news: sender, stop: &stop };
    let inlet = Inlet { news: receiver, stop: &stop };
    let reading = move || {
        if let Err(trouble) = read(&outlet) {
            // Nobody is there to hear it if that was the trouble.
            let _ = outlet.send(News::Failed(trouble));
        }
    };
    // Both ends belong to their threads, so that each hears when the other one is gone.
    guarded_beside(reading, move || writer.write_all(files, folders, &inlet)).1
}

fn stopped() -> io::Error {
    io::Error::other("stopped")
}

/// Passes on what it reads until it is told to stop.
struct Stoppable<'a, R> {
    inner: R,
    stop: &'a AtomicBool,
}

impl<R: Read> Read for Stoppable<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.stop.load(Ordering::Relaxed) { Err(stopped()) } else { self.inner.read(buffer) }
    }
}

impl<R: Seek> Seek for Stoppable<'_, R> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        self.inner.seek(to)
    }
}

// ---- reading, in the guarded thread

/// An entry of the installer to read.
struct Wanted<'a> {
    entry: usize,
    /// For a file stored whole. Parts are packed with zlib once more.
    whole: Option<&'a Item>,
}

fn first_entry(file: &Item) -> usize {
    match &file.stored {
        Stored::Whole { entry } => *entry,
        Stored::InParts(parts) => parts.first().map_or(0, |part| part.entry),
    }
}

/// The entries of all files, which have to follow each other as the files do.
fn wanted<'a>(files: &[&'a Item]) -> Result<Vec<Wanted<'a>>, Error> {
    let mut all: Vec<Wanted> = Vec::new();
    for &file in files {
        let entries = match &file.stored {
            Stored::Whole { entry } => vec![Wanted { entry: *entry, whole: Some(file) }],
            Stored::InParts(parts) => parts.iter().map(|part| Wanted { entry: part.entry, whole: None }).collect(),
        };
        for one in entries {
            if all.last().is_some_and(|last| last.entry >= one.entry) {
                return Err(damaged(file));
            }
            all.push(one);
        }
    }
    Ok(all)
}

impl Wanted<'_> {
    fn is(&self, entry: usize, location: &FileLocation) -> bool {
        let stored = location.file();
        let is_as_shown = |file: &Item| file.size == stored.size() && file.checksum == stored.checksum().to_string();
        self.entry == entry && self.whole.is_none_or(is_as_shown)
    }
}

fn read_entries(installer: &OpenInstaller, wanted: &[Wanted], outlet: &Outlet) -> Result<(), Trouble> {
    let stop = outlet.stop;
    let (exe, mut file) = installer.files().next().ok_or(Trouble::OtherSlices)?;
    file.rewind()?;
    let inno = Inno::new(BufReader::with_capacity(PIECE, Stoppable { inner: file, stop }))?;
    let mut inno = inno.located_at(&exe.path);
    if inno.slice_paths() != installer.slices {
        return Err(Trouble::OtherSlices);
    }

    let is_wanted = |index: usize| wanted.binary_search_by_key(&index, |one| one.entry).is_ok();
    let mut entries = inno.streaming_files(|entry| is_wanted(entry.index()));
    entries.stop_on(stop);
    for one in wanted {
        let other = || io::Error::new(ErrorKind::InvalidData, "not the entry that was shown");
        let (entry, reader) = entries.next().ok_or_else(other)??;
        if !one.is(entry.index(), entry.file_location()) {
            return Err(other().into());
        }
        let reader = Stoppable { inner: reader, stop };
        match one.whole {
            Some(_) => send_pieces(reader, outlet)?,
            None => send_pieces(ZlibDecoder::new(reader), outlet)?,
        }
    }
    Ok(())
}

fn send_pieces(mut from: impl Read, outlet: &Outlet) -> io::Result<()> {
    loop {
        let mut piece = Vec::with_capacity(PIECE);
        from.by_ref().take(PIECE as u64).read_to_end(&mut piece)?;
        // A full piece says nothing about the end. The library compares its checksum when it is asked for more after
        // the last byte, so the end counts only once a read has given nothing.
        let is_end = piece.len() < PIECE;
        if !piece.is_empty() {
            outlet.send(News::Piece(piece))?;
        }
        if is_end {
            return outlet.send(News::End);
        }
    }
}

// ---- writing, in the thread that asked for it

struct Writer<'a> {
    into: &'a Tree,
    create: &'a dyn Fn(&str) -> io::Result<File>,
    watch: &'a dyn Watch,
    progress: Progress,
    /// Those that are known to be there.
    folders: HashSet<String>,
}

impl Writer<'_> {
    fn write_all(mut self, files: &[&Item], folders: &[String], inlet: &Inlet) -> Result<Vec<Kept>, Failure> {
        for folder in folders {
            self.make_folder(folder)?;
        }
        let kept = files.iter().map(|file| self.write(file, inlet)).collect::<Result<_, _>>()?;
        self.tell()?;
        Ok(kept)
    }

    fn tell(&self) -> Result<(), Failure> {
        let Progress { done, all, file, files } = self.progress;
        self.watch.step(Step::Unpacking { done, all, file, files }).map_err(Failure::Here)
    }

    /// Makes it with all that it is in.
    fn make_folder(&mut self, path: &str) -> Result<(), Failure> {
        let ends = path.match_indices('/').map(|(at, _)| at).chain([path.len()]);
        for folder in ends.filter_map(|end| path.get(..end)) {
            if self.folders.contains(folder) {
                continue;
            }
            self.tell()?;
            self.into.create_folder(folder).map_err(|e| unwritten(folder, &e))?;
            self.folders.insert(folder.into());
        }
        Ok(())
    }

    fn write(&mut self, file: &Item, inlet: &Inlet) -> Result<Kept, Failure> {
        self.progress.file += 1;
        if let Some((folder, _)) = file.path.rsplit_once('/') {
            self.make_folder(folder)?;
        }
        self.tell()?;
        let failed = |e| unwritten(&file.path, &e);
        let mut out = (self.create)(&file.path).map_err(failed)?;
        let mut sha256 = Sha256::new();
        // The library has compared its own checksum for a whole file, but knows nothing about one in parts.
        let (promised, mut md5) = match &file.stored {
            Stored::Whole { .. } => (vec![file.size], None),
            Stored::InParts(parts) => (parts.iter().map(|part| part.size).collect(), Some(Md5::new())),
        };
        let mut size = 0;
        for mut left in promised {
            while let Some(piece) = self.next_piece(file, inlet)? {
                let length = piece.len() as u64;
                left = left.checked_sub(length).ok_or_else(|| Failure::Installer(damaged(file)))?;
                self.tell()?;
                out.write_all(&piece).map_err(failed)?;
                sha256.update(&piece);
                if let Some(md5) = &mut md5 {
                    md5.update(&piece);
                }
                self.progress.done += length;
                size += length;
            }
            if left > 0 {
                return Err(Failure::Installer(damaged(file)));
            }
        }
        if md5.is_some_and(|md5| hex(&md5.finalize()) != file.checksum) {
            return Err(Failure::Installer(damaged(file)));
        }
        Ok(Kept { path: file.path.clone(), size, sha256: hex(&sha256.finalize()) })
    }

    /// The next piece of this entry, or `None` at its end. The watcher is asked while nothing comes, so that Cancel
    /// also works while the library passes over much data.
    fn next_piece(&self, file: &Item, inlet: &Inlet) -> Result<Option<Vec<u8>>, Failure> {
        loop {
            return match inlet.news.recv_timeout(PATIENCE) {
                Ok(News::Piece(piece)) => Ok(Some(piece)),
                Ok(News::End) => Ok(None),
                Ok(News::Failed(Trouble::Read(e))) => Err(Failure::Installer(unread(file, &e))),
                Ok(News::Failed(Trouble::OtherSlices)) => {
                    Err(Failure::Installer(Error::new("The installer changed since you looked at it")))
                }
                Err(RecvTimeoutError::Timeout) => {
                    self.tell()?;
                    continue;
                }
                // It ended without a word, so it panicked.
                Err(RecvTimeoutError::Disconnected) => {
                    Err(Failure::Installer(Error::new(Refusal::panicked().to_string())))
                }
            };
        }
    }
}

pub(super) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// ---- what to say

fn damaged(file: &Item) -> Error {
    Error::new(Refusal::Damaged(shown(&file.path)).to_string())
}

fn unread(file: &Item, e: &io::Error) -> Error {
    let path = shown(&file.path);
    match e.kind() {
        // The data came, but makes no sense or ends too early. Files that are gone are noticed by `check`.
        ErrorKind::InvalidData
        | ErrorKind::InvalidInput
        | ErrorKind::UnexpectedEof
        | ErrorKind::NotFound
        | ErrorKind::Unsupported => damaged(file),
        ErrorKind::OutOfMemory => Error::new(format!("There is not enough memory to unpack \"{path}\"")),
        _ => Error::new(format!("The installer could not be read at \"{path}\": {}", in_words(e))),
    }
}

fn unwritten(path: &str, e: &io::Error) -> Failure {
    const GONE: [Errno; 6] = [Errno::IO, Errno::NODEV, Errno::NXIO, Errno::STALE, Errno::NOTCONN, Errno::NOENT];
    let why = match e.kind() {
        ErrorKind::AlreadyExists | ErrorKind::NotADirectory => "something else has this name already".into(),
        _ if Errno::from_io_error(e).is_some_and(|e| GONE.contains(&e)) => {
            "the drive does not answer. Is it still connected?".into()
        }
        _ => in_words(e),
    };
    Failure::Here(Error::new(format!("\"{}\" could not be written: {why}", shown(path))))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::super::read::Part;
    use super::*;
    use std::cell::Cell;
    use std::thread;
    use std::time::Instant;

    /// Says stop at this step.
    struct Stop(Cell<usize>);

    impl Watch for Stop {
        fn step(&self, _: Step) -> Result<(), Error> {
            self.0.set(self.0.get() - 1);
            if self.0.get() == 0 { Err(Error::new("Cancelled")) } else { Ok(()) }
        }
    }

    /// Writes one file of a million bytes, with this in place of the library.
    fn with_reader(
        read: impl FnOnce(&Outlet) -> Result<(), Trouble> + Send,
        create: &dyn Fn(&Tree) -> io::Result<File>,
        steps: usize,
    ) -> String {
        let dir = tempfile::tempdir().unwrap();
        let into = Tree::open(dir.path()).unwrap();
        let part = Part { entry: 0, size: 1_000_000 };
        let stored = Stored::InParts(vec![part]);
        let file = Item { path: "a".into(), size: part.size, checksum: String::new(), stored };
        let create = |_: &str| create(&into);
        let watch = Stop(Cell::new(steps));
        let progress = Progress { done: 0, all: 0, file: 0, files: 0 };
        let writer = Writer { into: &into, create: &create, watch: &watch, progress, folders: HashSet::new() };
        match side_by_side(read, writer, &[&file], &[]) {
            Err(Failure::Installer(e)) => format!("installer: {e}"),
            Err(Failure::Here(e)) => e.to_string(),
            Ok(kept) => format!("{kept:?}"),
        }
    }

    fn usual(tree: &Tree) -> io::Result<File> {
        tree.create("a", RIGHTS)
    }

    fn piece() -> News {
        News::Piece(vec![7; 1000])
    }

    #[test]
    fn a_panic_of_the_library_is_an_error() {
        let read = |outlet: &Outlet| -> Result<(), Trouble> {
            outlet.send(piece())?;
            panic!("a damaged installer")
        };
        let text = with_reader(read, &usual, 1000);
        assert_eq!(text, "installer: MachineCove cannot read this installer: something in it is damaged");
    }

    /// Each of these needs another answer from the user.
    #[test]
    fn a_full_drive_a_missing_one_and_an_unreadable_installer_are_told_apart() {
        let sends = |outlet: &Outlet| Ok(outlet.send(piece())?);
        let full = with_reader(sends, &|_| OpenOptions::new().write(true).open("/dev/full"), 1000);
        assert_eq!(full, "\"a\" could not be written: there is no space left");
        let gone = with_reader(sends, &|_| Err(Errno::IO.into()), 1000);
        assert_eq!(gone, "\"a\" could not be written: the drive does not answer. Is it still connected?");
        let unreadable = with_reader(|_| Err(io::Error::from(Errno::IO).into()), &usual, 1000);
        assert_eq!(unreadable, "installer: The installer could not be read at \"a\": Input/output error (os error 5)");
        let memory = with_reader(|_| Err(io::Error::from(ErrorKind::OutOfMemory).into()), &usual, 1000);
        assert_eq!(memory, "installer: There is not enough memory to unpack \"a\"");
    }

    /// Passing over much data gives no pieces for a long time.
    #[test]
    fn cancel_is_heard_while_nothing_arrives() {
        let begin = Instant::now();
        let waits = |outlet: &Outlet| {
            while !outlet.stop.load(Ordering::Relaxed) {
                thread::sleep(Duration::from_millis(1));
            }
            Ok(())
        };
        assert_eq!(with_reader(waits, &usual, 3), "Cancelled");
        assert!(begin.elapsed() < Duration::from_secs(1), "{:?}", begin.elapsed());
    }

    /// This one never looks whether it should stop, so only the closed channel can end it.
    #[test]
    fn a_reader_with_too_many_pieces_does_not_wait_for_ever() {
        let floods = |outlet: &Outlet| loop {
            outlet.send(News::Piece(vec![7; 1]))?;
        };
        assert_eq!(with_reader(floods, &usual, 20), "Cancelled");
    }

    #[test]
    fn a_stopped_reader_reads_no_more() {
        let stop = AtomicBool::new(false);
        let mut reader = Stoppable { inner: io::repeat(1), stop: &stop };
        assert_eq!(reader.read(&mut [0; 5]).unwrap(), 5);
        stop.store(true, Ordering::Relaxed);
        assert!(reader.read(&mut [0; 5]).is_err());
    }
}
