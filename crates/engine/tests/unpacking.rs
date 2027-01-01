//! Unpacking a GOG installer into a folder.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use flate2::Compression;
use flate2::write::ZlibEncoder;
use machinecove_core::gog::Bits::B64;
use machinecove_core::gog::Wants;
use machinecove_engine::installs::read::{Contents, Memory, Setup, Stored, read};
use machinecove_engine::installs::unpack::{Kept, OpenInstaller, Progress, unpack};
use machinecove_engine::installs::{Step, Watch};
use machinecove_engine::tree::Tree;
use machinecove_engine::{Error, Result};
use machinecove_testkit::setup::{Built, FakeEntry, FakeSetup, When};
use proptest::prelude::*;
use sha2::{Digest, Sha256};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn game() -> FakeSetup {
    FakeSetup::gog("1234567890", "A Pretend Game").info("")
}

/// An installer, a folder to unpack it into, and something outside that must never change.
struct World {
    dir: TempDir,
    setup: Setup,
    into: Tree,
}

/// What lies in a folder: the contents of its files, the targets of its links, and `None` for folders.
type Found = BTreeMap<String, Option<Vec<u8>>>;

impl World {
    #[track_caller]
    fn new(setup: &FakeSetup) -> Self {
        Self::built(&setup.build()).unwrap()
    }

    /// `None` if this installer is refused before unpacking.
    fn built(setup: &Built) -> Option<Self> {
        let dir = tempfile::tempdir().unwrap();
        let exe = setup.write(&dir.path().join("installer"), "setup").unwrap();
        for folder in ["outside", "work"] {
            fs::create_dir(dir.path().join(folder)).unwrap();
        }
        fs::write(dir.path().join("outside/file"), "outside").unwrap();
        let setup = read(&exe, Duration::ZERO, &Memory::default()).ok()?;
        let into = Tree::open(&dir.path().join("work")).unwrap();
        Some(Self { dir, setup, into })
    }

    fn contents(&self) -> Contents {
        self.setup.files(&Wants { language: "en-US".into(), bits: B64 }).unwrap()
    }

    fn unpack(&self) -> Result<Vec<Kept>> {
        self.unpack_with(&Quiet)
    }

    fn unpack_with(&self, watch: &dyn Watch) -> Result<Vec<Kept>> {
        let contents = self.contents();
        let all = contents.files.iter().map(|file| file.size).sum();
        unpack(&OpenInstaller::open(&self.setup)?, &contents, &self.into, of(0, all), watch)
    }

    #[track_caller]
    fn failure(&self) -> String {
        self.unpack().expect_err("an error").to_string()
    }

    fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    fn found(&self) -> Found {
        assert_eq!(fs::read(self.dir.path().join("outside/file")).unwrap(), b"outside");
        assert_eq!(fs::read_dir(self.dir.path().join("outside")).unwrap().count(), 1);
        let mut all = Found::new();
        look(&self.work(), "", &mut all);
        all
    }
}

fn look(folder: &Path, above: &str, all: &mut Found) {
    for entry in fs::read_dir(folder).unwrap() {
        let entry = entry.unwrap();
        let name = format!("{above}{}", entry.file_name().to_str().unwrap());
        let kind = entry.file_type().unwrap();
        let contents = if kind.is_dir() {
            look(&entry.path(), &format!("{name}/"), all);
            None
        } else if kind.is_symlink() {
            Some(fs::read_link(entry.path()).unwrap().into_os_string().into_encoded_bytes())
        } else {
            Some(fs::read(entry.path()).unwrap())
        };
        all.insert(name, contents);
    }
}

struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

/// Stops once this many bytes were written. Like the window's own, it cannot be shared between threads.
struct StopAfter(u64, Cell<Option<Instant>>);

impl StopAfter {
    fn new(bytes: u64) -> Self {
        Self(bytes, Cell::new(None))
    }
}

impl Watch for StopAfter {
    fn step(&self, step: Step) -> Result<()> {
        let Step::Unpacking { done, .. } = step else { panic!("{step:?}") };
        if done < self.0 {
            return Ok(());
        }
        self.1.set(Some(Instant::now()));
        Err(Error::new("Cancelled"))
    }
}

/// Does something once, as soon as this many bytes were written.
struct Meanwhile<'a>(u64, Cell<Option<&'a dyn Fn()>>);

impl<'a> Meanwhile<'a> {
    fn new(bytes: u64, act: &'a dyn Fn()) -> Self {
        Self(bytes, Cell::new(Some(act)))
    }
}

impl Watch for Meanwhile<'_> {
    fn step(&self, step: Step) -> Result<()> {
        if matches!(step, Step::Unpacking { done, .. } if done >= self.0)
            && let Some(act) = self.1.take()
        {
            act();
        }
        Ok(())
    }
}

/// Contents that cannot be made much smaller.
/// Before the first file, with so many bytes done already.
fn of(done: u64, all: u64) -> Progress {
    Progress { done, all, file: 0, files: 0 }
}

fn noise(length: usize) -> Vec<u8> {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state >> 32) as u8
    };
    std::iter::repeat_with(next).take(length).collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn deflated(bytes: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::fast());
    encoder.write_all(bytes).unwrap();
    encoder.finish().unwrap()
}

/// An installer with these files in parts.
fn with(files: &[(&str, &[u8])], part_size: usize) -> FakeSetup {
    files.iter().fold(game().part_size(part_size), |setup, (path, contents)| setup.file(path, contents))
}

/// GOG's entries for a file, with one text in all of them changed.
fn lying(path: &str, contents: &[u8], part_size: usize, from: &str, to: &str) -> FakeSetup {
    let mut changed = 0;
    let entries = FakeEntry::parts(path, contents, part_size, &When::default());
    let setup = entries.into_iter().fold(game().file("first", b"first"), |setup, mut entry| {
        for text in [&mut entry.when.before, &mut entry.when.after] {
            changed += usize::from(text.contains(from));
            *text = text.replace(from, to);
        }
        setup.entry(entry)
    });
    assert_eq!(changed, 1);
    setup
}

// ---- what comes out

/// All kinds of files at once, in every way that an installer can hold them.
#[test]
fn every_byte_and_every_folder_comes_out() {
    let (big, small) = (noise(700_000), noise(100));
    // As long as the pieces that are read at a time, and twice that.
    let (piece, pieces) = (noise(256 * 1024), noise(512 * 1024));
    let setup = game()
        .part_size(150_000)
        .folder("{app}/empty/inside")
        .folder("{app}/data")
        .file("play.exe", &small)
        .file("data/Maps/big.dat", &big)
        .file("DATA/maps/small.dat", &small)
        .file("data/nothing", b"")
        .dependency("__redist/MSVC2026_x64/VC_redist.x64.exe", &noise(5000))
        .entry(FakeEntry::new("{app}/whole.dat", &big))
        .entry(FakeEntry::new("{app}/webcache.zip", b"left out"))
        .entry(FakeEntry::new("{app}/again/whole.dat", &big))
        .entry(FakeEntry::new("{app}/one piece", &piece))
        .entry(FakeEntry::new("{app}/two pieces", &pieces))
        .file("parts/one piece", &piece)
        .file("parts/two pieces", &pieces);
    let expected: Found = [
        ("again", None),
        ("again/whole.dat", Some(&big)),
        ("data", None),
        ("data/Maps", None),
        ("data/Maps/big.dat", Some(&big)),
        ("data/Maps/small.dat", Some(&small)),
        ("data/nothing", Some(&Vec::new())),
        ("empty", None),
        ("empty/inside", None),
        ("one piece", Some(&piece)),
        ("parts", None),
        ("parts/one piece", Some(&piece)),
        ("parts/two pieces", Some(&pieces)),
        ("play.exe", Some(&small)),
        ("two pieces", Some(&pieces)),
        ("whole.dat", Some(&big)),
    ]
    .into_iter()
    .map(|(path, contents)| (path.to_string(), contents.cloned()))
    .collect();

    for (how, setup) in [
        ("in the program", setup.clone()),
        ("in slices", setup.clone().in_slices(100_000)),
        ("in one chunk", setup.clone().in_one_chunk().in_slices(1_000_000)),
        ("in LZMA", setup.clone().in_one_chunk().chunks_in_lzma1(1 << 20)),
        ("in LZMA2", setup.in_slices(300_000).chunks_in_lzma2(1 << 20)),
    ] {
        let world = World::new(&setup);
        let kept = world.unpack().unwrap_or_else(|e| panic!("{how}: {e}"));
        assert!(world.found() == expected, "{how}: {:?}", world.found().keys());
        let mut sums: Vec<_> = kept.into_iter().map(|file| (file.path, file.size, file.sha256)).collect();
        sums.sort();
        let files = expected.iter().filter_map(|(path, contents)| Some((path, contents.as_ref()?)));
        let right: Vec<_> = files.map(|(p, c)| (p.clone(), c.len() as u64, hex(&Sha256::digest(c)))).collect();
        assert_eq!(sums, right, "{how}");
        let mode = |path: &str| fs::metadata(world.work().join(path)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("play.exe"), mode("data")), (0o644, 0o755));
    }
}

#[test]
fn a_dlc_goes_into_the_folders_that_are_there() {
    let world = World::new(&with(&[("data/a", b"a")], 10));
    world.unpack().unwrap();
    let dlc = World::new(&with(&[("data/b", b"b")], 10).folder("{app}/data"));
    unpack(&OpenInstaller::open(&dlc.setup).unwrap(), &dlc.contents(), &world.into, of(1, 2), &Quiet).unwrap();
    let found = world.found();
    assert_eq!((found["data/a"].as_deref(), found["data/b"].as_deref()), (Some(&b"a"[..]), Some(&b"b"[..])));
}

#[test]
fn progress_counts_the_bytes_that_were_written() {
    #[derive(Default)]
    struct Steps(RefCell<Vec<(u64, u64)>>, RefCell<Vec<(usize, usize)>>);
    impl Watch for Steps {
        fn step(&self, step: Step) -> Result<()> {
            let Step::Unpacking { done, all, file, files } = step else { panic!("{step:?}") };
            self.0.borrow_mut().push((done, all));
            self.1.borrow_mut().push((file, files));
            Ok(())
        }
    }
    let world = World::new(&with(&[("a", &noise(900_000)), ("b", b""), ("c", b"c")], 400_000));
    let steps = Steps::default();
    let installer = OpenInstaller::open(&world.setup).unwrap();
    unpack(
        &installer,
        &world.contents(),
        &world.into,
        Progress { done: 1000, all: 2_000_000, file: 4, files: 9 },
        &steps,
    )
    .unwrap();
    let mut files = steps.1.into_inner();
    files.dedup();
    assert_eq!(files, [(5, 9), (6, 9), (7, 9)], "four files came before these");
    let steps = steps.0.into_inner();
    assert_eq!((steps[0], *steps.last().unwrap()), ((1000, 2_000_000), (901_001, 2_000_000)));
    assert!(steps.is_sorted() && steps.iter().all(|(_, all)| *all == 2_000_000));
    assert!(steps.windows(2).all(|two| two[1].0 - two[0].0 <= 256 * 1024), "{steps:?}");
}

// ---- damaged and hostile installers

#[test]
fn damage_is_named_by_file() {
    let contents = noise(5000);
    let wrong = "0123456789abcdef0123456789abcdef";
    let entries = FakeEntry::parts("data/bad", &contents, 2000, &When::default());
    let sum = entries[0].when.before.split('\'').nth(1).unwrap().to_string();
    let whole = |contents: &[u8]| game().entry(FakeEntry::new("{app}/data/bad", contents).checksum([7; 20]));
    let part = |from: &str, to: &str| lying("data/bad", &contents, 2000, from, to);
    for (how, setup) in [
        ("another checksum", part(&sum, wrong)),
        ("less than promised", part(", 1000)", ", 1001)")),
        ("more than promised", part(", 1000)", ", 999)")),
        ("nothing promised", part(", 1000)", ", 0)")),
        ("a whole file", whole(&contents)),
        ("a whole file as long as a piece", whole(&noise(256 * 1024))),
        ("an empty file", whole(b"")),
    ] {
        let world = World::new(&setup);
        let failure = world.failure();
        assert_eq!(failure, "This installer is damaged at data/bad. Copy it again.", "{how}");
        assert!(world.found()["data/bad"].as_ref().unwrap().len() <= 256 * 1024, "{how}");
    }
}

/// A few thousand bytes that would become as much as anybody likes.
#[test]
fn a_part_never_writes_more_than_it_promised() {
    let world = World::new(&lying("bomb", &vec![0; 50_000_000], usize::MAX, ", 50000000)", ", 600000)"));
    assert!(world.failure().contains("damaged at bomb"));
    let written = world.found()["bomb"].as_ref().unwrap().len();
    assert!(written <= 600_000, "{written}");
}

#[test]
fn a_part_that_is_left_out_is_noticed() {
    let world = World::new(&with(&[("a", &noise(3000))], 1000));
    let installer = OpenInstaller::open(&world.setup).unwrap();
    for gone in 0..3 {
        let mut contents = world.contents();
        let Stored::InParts(parts) = &mut contents.files[0].stored else { panic!() };
        parts.remove(gone);
        let failure = unpack(&installer, &contents, &world.into, of(0, 3000), &Quiet).unwrap_err().to_string();
        assert!(failure.contains("damaged at a."), "{failure}");
        world.into.remove("a").unwrap();
    }
}

/// What was shown and what is unpacked have to be the same.
#[test]
fn entries_that_are_not_those_that_were_shown_are_refused() {
    let world = World::new(&game().entry(FakeEntry::new("{app}/a", b"aa")).entry(FakeEntry::new("{app}/b", b"bb")));
    let installer = OpenInstaller::open(&world.setup).unwrap();
    let changes: [fn(&mut Contents); 4] = [
        |contents| contents.files[0].checksum = contents.files[1].checksum.clone(),
        |contents| contents.files[0].size += 1,
        |contents| contents.files[0].stored = Stored::Whole { entry: 77 },
        |contents| contents.files[0].stored = contents.files[1].stored.clone(),
    ];
    for change in changes {
        let mut contents = world.contents();
        change(&mut contents);
        let failure = unpack(&installer, &contents, &world.into, of(0, 4), &Quiet).unwrap_err().to_string();
        assert!(failure.contains("damaged at "), "{failure}");
        let _ = world.into.remove("a");
    }
}

/// The slice is as long as it says, but the chunk in it is not.
#[test]
fn a_chunk_that_ends_too_early_is_damage() {
    let mut setup = with(&[("a", &noise(3000))], 10_000).in_slices(1_000_000).build();
    let short = setup.slices[0].len() - 100;
    setup.slices[0].truncate(short);
    setup.slices[0][8..12].copy_from_slice(&(short as u32).to_le_bytes());
    assert!(World::built(&setup).unwrap().failure().contains("damaged at a."));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Every byte that comes out is right, or it is an error. The library checks no part of a file in parts, only we.
    #[test]
    fn a_changed_byte_is_noticed_or_does_not_matter(place in 0.0..1.0_f64, value: u8, packing in 0..3) {
        let files: [(&str, &[u8]); 2] = [("a", &noise(3000)), ("b/c", &[7; 5000])];
        let setup = with(&files, 1000).entry(FakeEntry::new("{app}/whole", &noise(2000))).in_slices(4000);
        let mut setup = match packing {
            0 => setup.build(),
            1 => setup.in_one_chunk().chunks_in_lzma1(1 << 16).build(),
            _ => setup.in_one_chunk().chunks_in_lzma2(1 << 16).build(),
        };
        let mut place = (setup.slices.iter().map(Vec::len).sum::<usize>() as f64 * place) as usize;
        for slice in &mut setup.slices {
            if let Some(byte) = slice.get_mut(place) {
                *byte = value;
                break;
            }
            place -= slice.len();
        }
        if let Some(world) = World::built(&setup) && world.unpack().is_ok() {
            let found = world.found();
            for (path, contents) in files.iter().chain(&[("whole", noise(2000).as_slice())]) {
                prop_assert!(found[*path].as_deref() == Some(*contents), "{}", path);
            }
        }
    }
}

// ---- never over anything, never outside

#[test]
fn nothing_that_is_there_is_written_over() {
    let setup = with(&[("data/a", b"new"), ("b", b"new")], 10);
    type Make = fn(&Path);
    let makes: [(&str, Make); 4] = [
        ("\"data/a\"", |work| {
            fs::create_dir(work.join("data")).unwrap();
            fs::write(work.join("data/a"), "old").unwrap();
        }),
        ("\"data\"", |work| symlink("../outside", work.join("data")).unwrap()),
        ("\"data\"", |work| fs::write(work.join("data"), "old").unwrap()),
        ("\"b\"", |work| symlink("../outside/file", work.join("b")).unwrap()),
    ];
    for (name, make) in makes {
        let world = World::new(&setup);
        make(&world.work());
        let before = world.found();
        assert_eq!(world.failure(), format!("{name} could not be written: something else has this name already"));
        let after = world.found();
        assert!(before.iter().all(|(path, contents)| after[path] == *contents), "{name}: {after:?}");
    }
}

// ---- stopping

#[test]
fn cancel_stops_in_the_middle_of_a_large_file() {
    let world = World::new(&with(&[("big", &vec![0; 40_000_000])], usize::MAX));
    let watch = StopAfter::new(5_000_000);
    assert_eq!(world.unpack_with(&watch).unwrap_err().to_string(), "Cancelled");
    assert!(watch.1.get().unwrap().elapsed() < Duration::from_secs(1));
    let written = world.found()["big"].as_ref().unwrap().len();
    assert!((5_000_000..5_300_000).contains(&written), "{written}");
}

/// The tests of installing pretend a power cut this way, so nothing may catch it.
#[test]
fn a_panic_in_the_watcher_goes_through() {
    struct Dead;
    struct Die;
    impl Watch for Die {
        fn step(&self, step: Step) -> Result<()> {
            if matches!(step, Step::Unpacking { done, .. } if done > 0) { panic_any(Dead) } else { Ok(()) }
        }
    }
    let world = World::new(&with(&[("big", &vec![0; 10_000_000])], usize::MAX));
    let dead = catch_unwind(AssertUnwindSafe(|| world.unpack_with(&Die))).unwrap_err();
    assert!(dead.is::<Dead>());
    assert!(!world.found()["big"].as_ref().unwrap().is_empty(), "nothing is cleared away");
}

// ---- the installer's own files

const CHANGED: &str = "The installer changed since you looked at it";

/// The same contents, size and time, but another file.
fn replace_by_copy(path: &Path) {
    let time = fs::metadata(path).unwrap().modified().unwrap();
    let copy = path.with_extension("copy");
    fs::copy(path, &copy).unwrap();
    File::options().write(true).open(&copy).unwrap().set_modified(time).unwrap();
    fs::rename(&copy, path).unwrap();
}

fn grow(path: &Path) {
    File::options().append(true).open(path).unwrap().write_all(b"x").unwrap();
}

#[test]
fn only_the_installer_that_was_shown_is_opened() {
    let setup = with(&[("a", &noise(3000))], 1000).in_slices(1000);
    for name in ["setup.exe", "setup-2.bin"] {
        let world = World::new(&setup);
        let path = world.dir.path().join("installer").join(name);
        let installer = OpenInstaller::open(&world.setup).unwrap();
        assert_eq!(installer.files().count(), 1 + world.setup.slices.len());
        installer.check().unwrap();

        // Every name still has to lead to the file that is open.
        replace_by_copy(&path);
        let failure = installer.check().unwrap_err().to_string();
        assert!(failure.contains(CHANGED) && failure.contains(name), "{failure}");
        let failure = unpack(&installer, &world.contents(), &world.into, of(0, 3000), &Quiet).unwrap_err().to_string();
        assert!(failure.contains(CHANGED) && world.found().is_empty(), "{failure}");
        // Opened afresh, a file with the same size and time counts as the one that was shown.
        world.unpack().unwrap();

        grow(&path);
        let failure = OpenInstaller::open(&world.setup).err().unwrap().to_string();
        assert!(failure.contains(CHANGED) && failure.contains(name), "{failure}");
        fs::remove_file(&path).unwrap();
        let failure = OpenInstaller::open(&world.setup).err().unwrap().to_string();
        assert!(failure.contains("no longer there") && failure.contains(name), "{failure}");
        // Opening a pipe would wait for ever.
        assert!(Command::new("mkfifo").arg(&path).status().unwrap().success());
        assert!(OpenInstaller::open(&world.setup).is_err());
    }
}

#[test]
fn a_change_while_unpacking_is_noticed() {
    let setup = with(&[("a", &noise(3_000_000))], 1_000_000).in_slices(1_000_000);
    type Act = fn(&Path);
    let acts: [(&str, &str, Act); 5] = [
        ("setup.exe", CHANGED, replace_by_copy),
        ("setup-3.bin", CHANGED, replace_by_copy),
        ("setup.exe", CHANGED, grow),
        ("setup-1.bin", "no longer there", |path| fs::remove_file(path).unwrap()),
        // Otherwise this would count as damage.
        ("setup-3.bin", CHANGED, |path| fs::write(path, "something else").unwrap()),
    ];
    for (name, expected, act) in acts {
        let world = World::new(&setup);
        let path = world.dir.path().join("installer").join(name);
        let failure = world.unpack_with(&Meanwhile::new(1, &|| act(&path))).unwrap_err().to_string();
        assert!(failure.contains(expected) && failure.contains(name), "{failure}");
    }
}

/// If the slices were renamed, the library takes those that have the installer's name first.
#[test]
fn a_slice_under_a_better_name_is_not_taken() {
    let world = World::new(&with(&[("a", b"a")], 10));
    let mut setup = world.setup.clone();
    setup.slices.push(world.dir.path().join("installer/setup-1.bin"));
    let installer = OpenInstaller::open(&setup).unwrap();
    let failure = unpack(&installer, &world.contents(), &world.into, of(0, 1), &Quiet).unwrap_err().to_string();
    assert!(failure.contains(CHANGED), "{failure}");
}

// ---- a process of its own, so that nothing else is counted

const EXE: &str = "MACHINECOVE_TEST_UNPACK";
const LARGE: u64 = 300_000_000;
/// Of that many zeros.
const LARGE_MD5: &str = "4baf99888b333a7330f5c97c17e5a9df";
const MOST_MEGABYTES: u64 = 100;

fn threads() -> usize {
    fs::read_dir("/proc/self/task").unwrap().count()
}

/// Waits until there are only so many threads, and says how many there are. Linux lists a thread for a moment longer
/// than it takes to join it.
fn threads_down_to(expected: usize) -> usize {
    let end = Instant::now() + Duration::from_secs(2);
    while threads() > expected && Instant::now() < end {
        thread::sleep(Duration::from_millis(1));
    }
    threads()
}

/// Not a test of its own: this is the program that the test below starts.
#[test]
fn child() {
    let Ok(exe) = std::env::var(EXE) else { return };
    let setup = read(Path::new(&exe), Duration::ZERO, &Memory::default()).unwrap();
    let contents = setup.files(&Wants { language: "en-US".into(), bits: B64 }).unwrap();
    let installer = OpenInstaller::open(&setup).unwrap();
    let work = |name: &str| {
        let folder = Path::new(&exe).with_file_name(name);
        fs::create_dir(&folder).unwrap();
        Tree::open(&folder).unwrap()
    };

    let before = threads();
    let watch = StopAfter::new(LARGE / 20);
    unpack(&installer, &contents, &work("stopped"), of(0, LARGE), &watch).unwrap_err();
    assert_eq!(threads_down_to(before), before, "a thread is left behind");

    let kept = unpack(&installer, &contents, &work("work"), of(0, LARGE), &Quiet).unwrap();
    assert_eq!((kept.len(), kept[0].size), (1, LARGE));
    let status = fs::read_to_string("/proc/self/status").unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
    println!("\nresult {}", most.trim().trim_end_matches(" kB").parse::<u64>().unwrap() / 1000);
}

#[test]
fn a_huge_file_takes_little_memory() {
    let size = LARGE as usize / 3;
    let stored = deflated(&vec![0; size]);
    let after = format!("after_install('{LARGE_MD5}', {}, {size})", stored.len());
    let part = FakeEntry::new("{tmp}/ab/cd\\part", &stored).when(When { after, ..When::default() });
    let mut first = part.clone();
    first.when.before = format!("before_install('{LARGE_MD5}', 'huge', 3)");
    let dir = tempfile::tempdir().unwrap();
    let setup = game().entry(first).entry(part.clone()).entry(part);
    let exe = setup.write(dir.path(), "setup").unwrap();

    let this = std::env::current_exe().unwrap();
    let output = Command::new(this).args(["child", "--exact", "--nocapture"]).env(EXE, exe).output().unwrap();
    let text = String::from_utf8_lossy(&output.stdout);
    let errors = String::from_utf8_lossy(&output.stderr);
    let megabytes = text.lines().find_map(|line| line.strip_prefix("result ")).unwrap_or_else(|| panic!("{errors}"));
    println!("{megabytes} MB");
    assert!(megabytes.parse::<u64>().unwrap() < MOST_MEGABYTES, "{megabytes} MB");
    let written = fs::metadata(dir.path().join("work/huge")).unwrap();
    assert_eq!(written.size(), LARGE);
}
