//! An install may fail or stop dead at any moment. Whatever happens, there is no game folder or a complete one
//! afterwards, the installer is still there, and nothing else was touched.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::gog::Bits::B64;
use machinecove_core::gog::Wants;
use machinecove_engine::installs::read::{Memory, Setup, read};
use machinecove_engine::installs::{
    Case, Decision, Done, Installs, Order, Outlook, Step, Unsettled, WORK_FOLDER, Watch,
};
use machinecove_engine::{Error, Result};
use machinecove_testkit::setup::{Built, FakeEntry, FakeSetup};
use machinecove_testkit::{FakeExe, gog_notes, write};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const TITLE: &str = "A Pretend Game";
/// The installer lies in a folder with the game's own name.
const NAME: &str = "A Pretend Game (GOG)";
const NEXT_NAME: &str = "A Pretend Game (GOG 2)";
const GAME: &str = "1234567890";
const ID: &str = "0123456789abcdef0123456789abcdef";
const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_798_718_400)
}

struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum How {
    /// As when a drive is full or a file cannot be written.
    Fail,
    /// As when the power goes. Nothing of the program runs any more.
    StopDead,
}

struct Dead;

/// Stops at the given step, counted from zero. Before that, it may do something at each step.
struct Stop<'a> {
    at: u32,
    how: How,
    now: Cell<u32>,
    meanwhile: &'a dyn Fn(Step),
}

impl Stop<'_> {
    fn new(at: u32, how: How) -> Self {
        Self { at, how, now: Cell::new(0), meanwhile: &|_| () }
    }
    fn was_reached(&self) -> bool {
        self.now.get() > self.at
    }
    fn run<T>(&self, work: impl FnOnce(&dyn Watch) -> T) -> Option<T> {
        unless_dead(|| work(self))
    }
}

/// `None` if it stopped dead.
fn unless_dead<T>(work: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(work)) {
        Ok(done) => Some(done),
        Err(e) if e.is::<Dead>() => None,
        Err(e) => std::panic::resume_unwind(e),
    }
}

impl Watch for Stop<'_> {
    fn step(&self, step: Step) -> Result<()> {
        let now = self.now.get();
        self.now.set(now + 1);
        match self.how {
            _ if now != self.at => {
                (self.meanwhile)(step);
                Ok(())
            }
            How::Fail => Err(Error::new("a pretend failure")),
            How::StopDead => panic_any(Dead),
        }
    }
}

/// Fails first, and is stopped once more while that is cleared up.
struct Twice<'a>(Stop<'a>, Stop<'a>);

impl Watch for Twice<'_> {
    fn step(&self, step: Step) -> Result<()> {
        self.0.step(step).and(self.1.step(step))
    }
}

/// Does something at every step, and never stops.
struct Meanwhile<F>(F);

impl<F: Fn(Step)> Watch for Meanwhile<F> {
    fn step(&self, step: Step) -> Result<()> {
        (self.0)(step);
        Ok(())
    }
}

/// Everything below a folder: files with their contents, links with their targets, and folders.
type Picture = BTreeMap<String, Option<Vec<u8>>>;

fn picture(top: &Path) -> Picture {
    let mut all = Picture::new();
    let mut open = vec![top.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(top).unwrap().to_str().unwrap().to_string();
            if path.is_symlink() {
                all.insert(name, Some(fs::read_link(&path).unwrap().into_os_string().into_encoded_bytes()));
            } else if path.is_dir() {
                all.insert(name, None);
                open.push(path);
            } else {
                all.insert(name, Some(fs::read(&path).unwrap()));
            }
        }
    }
    all
}

/// Contents that cannot be made much smaller.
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

/// The files of the pretend game, apart from GOG's notes.
fn files() -> [(&'static str, Vec<u8>); 5] {
    [
        ("play.exe", FakeExe::gui().build()),
        ("data/Maps/big.dat", noise(9000)),
        ("data/Maps/small.dat", b"small".to_vec()),
        ("data/nothing", Vec::new()),
        ("whole.dat", b"stored whole".to_vec()),
    ]
}

fn notes() -> String {
    gog_notes(TITLE, GAME, GAME, Some(("play.exe", "", "")))
}

fn game() -> FakeSetup {
    let setup = FakeSetup::gog(GAME, TITLE).part_size(4000).folder("{app}/empty/inside").info(&notes());
    files().iter().fold(setup, |setup, (path, contents)| match *path {
        "whole.dat" => setup.entry(FakeEntry::new("{app}/whole.dat", contents)),
        path => setup.file(path, contents),
    })
}

/// An installer in two slices, built only once.
fn built() -> &'static Built {
    static BUILT: OnceLock<Built> = OnceLock::new();
    BUILT.get_or_init(|| {
        let built = game().in_slices(8000).build();
        assert_eq!(built.slices.len(), 2);
        built
    })
}

fn complete() -> Picture {
    let mut all: Picture = files().into_iter().map(|(path, contents)| (path.into(), Some(contents))).collect();
    all.insert(format!("goggame-{GAME}.info"), Some(notes().into_bytes()));
    all.extend(["data", "data/Maps", "empty", "empty/inside"].map(|folder| (folder.into(), None)));
    all
}

/// The files as a record lists them.
fn listed(all: &Picture) -> Value {
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let files = all.iter().filter_map(|(path, contents)| Some((path, contents.as_ref()?)));
    files.map(|(path, c)| json!({ "path": path, "size": c.len(), "sha256": hex(&Sha256::digest(c)) })).collect()
}

fn put(folder: &Path, all: &Picture) {
    fs::create_dir_all(folder).unwrap();
    for (path, contents) in all {
        match contents {
            Some(contents) => write(folder.join(path), contents).unwrap(),
            None => fs::create_dir_all(folder.join(path)).unwrap(),
        }
    }
}

struct World {
    dir: tempfile::TempDir,
    folders: Vec<PathBuf>,
    setups: Vec<Setup>,
    free: Cell<u64>,
    /// What the games folders held before.
    before: Picture,
}

impl World {
    /// A game that was there before, a folder with the wanted name that holds the installer, and other things.
    fn new() -> Self {
        Self::with(&[built().clone()])
    }

    fn with(installers: &[Built]) -> Self {
        // In memory, because every install waits for the disk several times.
        let dir = tempfile::tempdir_in("/dev/shm").or_else(|_| tempfile::tempdir()).unwrap();
        let games = dir.path().join("all/games");
        let folders = vec![games.clone(), dir.path().join("all/more")];
        write(games.join("Old Game/old.exe"), FakeExe::gui().build()).unwrap();
        write(games.join("Old Game/save.dat"), "precious").unwrap();
        write(games.join("Old Game/goggame-999.info"), gog_notes("Old Game", "999", "999", None)).unwrap();
        // Looks like one of ours, but no record says so.
        write(games.join(format!("{WORK_FOLDER}{OTHER_ID}/file")), "a stranger's").unwrap();
        write(games.join("notes.txt"), "beside").unwrap();
        fs::create_dir(&folders[1]).unwrap();
        symlink("../games/Old Game", folders[1].join("link")).unwrap();
        let read_one = |(number, built): (usize, &Built)| {
            let exe = built.write(&games.join(TITLE), &format!("setup{number}")).unwrap();
            read(&exe, Duration::ZERO, &Memory::default()).unwrap()
        };
        let setups = installers.iter().enumerate().map(read_one).collect();
        let before = picture(&dir.path().join("all"));
        Self { dir, folders, setups, free: Cell::new(u64::MAX), before }
    }

    fn games(&self) -> PathBuf {
        self.folders[0].clone()
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn order(&self) -> Order {
        let wants = Wants { language: "en-US".into(), bits: B64 };
        Order { setups: self.setups.clone(), root: self.games(), wants, delete_installers: false }
    }

    fn with_installs<T>(&self, f: impl FnOnce(&Installs) -> T) -> T {
        let (data, free) = (self.data(), |_: &Path| Ok(self.free.get()));
        f(&Installs { data: &data, folders: &self.folders, free: &free, now: &now })
    }

    fn install(&self, watch: &dyn Watch) -> Result<Done> {
        self.with_installs(|installs| installs.install(&self.order(), watch))
    }

    #[track_caller]
    fn failure(&self) -> String {
        self.install(&Quiet).expect_err("an error").to_string()
    }

    fn outlook(&self) -> Result<Outlook> {
        self.with_installs(|installs| installs.outlook(&self.order()))
    }

    fn settle(&self) -> Vec<Unsettled> {
        self.settle_with(&Quiet).unwrap()
    }

    fn settle_with(&self, watch: &dyn Watch) -> Result<Vec<Unsettled>> {
        self.with_installs(|installs| installs.settle(watch))
    }

    /// What settling finds, when there is only one thing to find. Looking alone has to find the same.
    #[track_caller]
    fn settled(&self) -> Case {
        let seen = self.with_installs(|installs| installs.look()).unwrap();
        let mut all = self.settle();
        assert_eq!(seen, all);
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0).what
    }

    fn decide(&self, decision: Decision) -> Result<()> {
        self.with_installs(|installs| installs.decide(ID, decision, &Quiet))
    }

    fn finished(&self) -> Vec<(PathBuf, SystemTime)> {
        let all = self.with_installs(|installs| installs.finished()).unwrap();
        all.into_iter().map(|one| (one.place, one.at)).collect()
    }

    /// The names of all records.
    fn records(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.data().join("installs")) else { return Vec::new() };
        let mut all: Vec<String> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    fn record(&self) -> Value {
        let names = self.records();
        assert_eq!(names.len(), 1, "{names:?}");
        serde_json::from_slice(&fs::read(self.data().join("installs").join(&names[0])).unwrap()).unwrap()
    }

    /// Writes a record by hand, for an install of the whole game under [`NAME`].
    fn put_record(&self, id: &str, number: u64, state: Value) {
        self.put_record_of(id, number, state, &complete());
    }

    fn put_record_of(&self, id: &str, number: u64, state: Value, files: &Picture) {
        let record = json!({
            "format": 1, "id": id, "number": number, "state": state, "root": self.games(), "name": NAME,
            "title": TITLE, "language": "en-US", "files": listed(files), "installers": [],
            "products": [{ "id": GAME, "version": "1.0", "build": "77", "has_notes": true }],
        });
        write(self.data().join(format!("installs/{id}.json")), record.to_string()).unwrap();
    }

    fn work(&self) -> PathBuf {
        self.games().join(format!("{WORK_FOLDER}{ID}"))
    }

    fn place(&self) -> PathBuf {
        self.games().join(NAME)
    }

    /// What is in the games folders now and was not there before. Everything that was there has to be as it was.
    #[track_caller]
    fn added(&self, when: &str) -> Picture {
        let mut now = picture(&self.dir.path().join("all"));
        for (path, contents) in &self.before {
            assert!(now.remove(path).as_ref() == Some(contents), "{when}: {path} was touched");
        }
        now
    }

    /// Whether the game is there. It must be complete then, and nothing else may be new.
    #[track_caller]
    fn has_all_or_nothing(&self, name: &str, when: &str) -> bool {
        let added = self.added(when);
        let above = format!("games/{name}");
        let expected = complete().into_iter().map(|(path, contents)| (format!("{above}/{path}"), contents));
        let expected: Picture = expected.chain([(above.clone(), None)]).collect();
        assert!(added.is_empty() || added == expected, "{when}: {:?}", added.keys());
        !added.is_empty()
    }
}

/// Runs the test for each step until there are no more, on several threads.
fn for_every_step(test: impl Fn(u32) -> bool + Sync) -> u32 {
    let (next, end) = (AtomicU32::new(0), AtomicU32::new(u32::MAX));
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, Ordering::SeqCst);
                    if n >= end.load(Ordering::SeqCst) {
                        return;
                    }
                    if !test(n) {
                        end.fetch_min(n, Ordering::SeqCst);
                        return;
                    }
                }
            });
        }
    });
    end.into_inner()
}

/// Panics are part of these tests, so they are not worth a message each.
fn hush() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if !info.payload().is::<Dead>() {
                usual(info);
            }
        }));
    });
}

// ---- an install that nothing disturbs

#[test]
fn a_game_is_installed_under_a_free_name() {
    let w = World::new();
    let done = w.install(&Quiet).unwrap();
    assert_eq!((&done.place, done.title.as_str()), (&w.place(), TITLE));
    assert_eq!(done.exe, Some(w.place().join("play.exe")));
    assert_eq!((done.deleted, done.kept), (vec![], vec![]));
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
    assert_eq!(w.finished(), [(w.place(), now())]);
    assert_eq!(w.settle(), []);

    let record = w.record();
    assert_eq!((&record["name"], &record["language"]), (&json!(NAME), &json!("en-US")));
    assert_eq!(record["products"], json!([{ "id": GAME, "version": "1.0", "build": "77", "has_notes": true }]));
    let mut files = record["files"].as_array().unwrap().clone();
    files.sort_by_key(|file| file["path"].as_str().unwrap().to_string());
    assert_eq!(Value::Array(files), listed(&complete()));
    let installers: Vec<PathBuf> =
        record["installers"].as_array().unwrap().iter().map(|i| i["path"].as_str().unwrap().into()).collect();
    let all: Vec<PathBuf> = w.setups[0].stamp.iter().map(|stamp| stamp.path.clone()).collect();
    assert_eq!((installers.len(), installers), (3, all));
}

#[test]
fn the_title_alone_is_the_first_choice_for_a_name() {
    let mut w = World::new();
    let elsewhere = Order { root: w.folders[1].clone(), ..w.order() };
    let done = w.with_installs(|installs| installs.install(&elsewhere, &Quiet)).unwrap();
    assert_eq!(done.place, w.folders[1].join(TITLE));

    w = World::new();
    fs::write(w.place(), "a file has the next name").unwrap();
    w.before = picture(&w.dir.path().join("all"));
    assert_eq!(w.outlook().unwrap().place, w.games().join(NEXT_NAME));
    assert_eq!(w.install(&Quiet).unwrap().place, w.games().join(NEXT_NAME));
    assert!(w.has_all_or_nothing(NEXT_NAME, "afterwards"));
}

/// Another program may make a folder of this name at any moment before the rename.
#[test]
fn a_name_that_is_taken_at_the_last_moment_is_not_touched() {
    let mut tried = 0;
    loop {
        let mut w = World::new();
        let (seen, place) = (Cell::new(0), w.place());
        let watch = Meanwhile(|step| {
            if step == Step::Placing && seen.replace(seen.get() + 1) == tried && !place.exists() {
                write(place.join("file"), "a stranger's").unwrap();
            }
        });
        let done = w.install(&watch).unwrap();
        if done.place == w.place() {
            break;
        }
        assert_eq!(done.place, w.games().join(NEXT_NAME));
        assert_eq!(done.exe, Some(done.place.join("play.exe")));
        for path in [format!("games/{NAME}"), format!("games/{NAME}/file")] {
            w.before.insert(path.clone(), path.ends_with("file").then(|| b"a stranger's".to_vec()));
        }
        assert!(w.has_all_or_nothing(NEXT_NAME, "afterwards"));
        assert_eq!(w.record()["name"], NEXT_NAME);
        tried += 1;
    }
    assert_eq!(tried, 2, "before the record, and before the rename");
}

#[test]
fn a_game_without_a_program_is_installed_all_the_same() {
    let w = World::with(&[FakeSetup::gog(GAME, TITLE).info("").file("data/a", b"a").build()]);
    let done = w.install(&Quiet).unwrap();
    assert_eq!((done.place, done.exe), (w.place(), None));
    assert_eq!(fs::read(w.place().join("data/a")).unwrap(), b"a");
    assert_eq!(w.finished(), [(w.place(), now())], "also without GOG's notes");
}

/// Everything is made for a list of installers, the game first.
#[test]
fn a_dlc_goes_into_the_game_in_the_same_step() {
    let dlc = FakeSetup::gog("55", "More Of It").addon_of(GAME).file("DATA/maps/more.dat", b"more");
    let dlc = dlc.file("data/maps/SMALL.dat", b"small").build();
    let w = World::with(&[built().clone(), dlc.clone()]);
    let bytes = Cell::new((0, 0));
    let watch = Meanwhile(|step| {
        if let Step::Unpacking { done, all } = step {
            assert!(done >= bytes.get().0 && done <= all);
            bytes.set((done, all));
        }
    });
    let done = w.install(&watch).unwrap();
    assert_eq!(done.title, TITLE);
    let there = picture(&done.place);
    assert_eq!(there["data/Maps/more.dat"].as_deref(), Some(&b"more"[..]));
    assert_eq!(there.len(), complete().len() + 2, "and the notes of the DLC");
    let sum = there.values().flatten().map(|contents| contents.len() as u64).sum::<u64>();
    assert_eq!(bytes.get(), (sum, sum));
    let ids: Vec<Value> = w.record()["products"].as_array().unwrap().iter().map(|p| p["id"].clone()).collect();
    assert_eq!(ids, [GAME, "55"]);

    let other = FakeSetup::gog("55", "More Of It").addon_of(GAME).file("data/Maps/small.dat", b"other").build();
    let w = World::with(&[built().clone(), other]);
    assert!(w.failure().contains("two different things called \"data/Maps/small.dat\""), "{}", w.failure());
    assert!(!w.has_all_or_nothing(NAME, "a clash"));
}

#[test]
fn an_installer_stays_until_deleting_is_possible() {
    let w = World::new();
    let order = Order { delete_installers: true, ..w.order() };
    let done = w.with_installs(|installs| installs.install(&order, &Quiet)).unwrap();
    assert!(done.deleted.is_empty());
    assert_eq!(done.kept.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), {
        w.setups[0].stamp.iter().map(|stamp| stamp.path.clone()).collect::<Vec<_>>()
    });
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
}

// ---- refused before anything is written

impl World {
    /// Nothing at all was written, not even a record.
    #[track_caller]
    fn assert_untouched(&self) {
        assert!(self.added("refused").is_empty(), "{:?}", self.added("refused").keys());
        assert_eq!(self.records(), [""; 0]);
    }
}

#[test]
fn space_is_counted_in_whole_blocks_and_one_gigabyte_stays_free() {
    let w = World::new();
    let outlook = w.outlook().unwrap();
    let block = rustix::fs::statvfs(w.games()).unwrap().f_frsize;
    let sizes: Vec<u64> = complete().values().map(|c| c.as_ref().map_or(0, |c| c.len() as u64)).collect();
    // Folders take a block too, and so does the game's own.
    let folders = complete().values().filter(|c| c.is_none()).count() as u64 + 1;
    let blocks = sizes.iter().map(|size| size.div_ceil(block)).sum::<u64>() + folders;
    assert_eq!(outlook.bytes, sizes.iter().sum::<u64>());
    assert_eq!(outlook.needed, blocks * block + 1_000_000_000);
    assert_eq!((outlook.place.clone(), outlook.free), (w.place(), u64::MAX));
    assert!(outlook.must_fit().is_ok());

    w.free.set(outlook.needed - 1);
    assert!(w.outlook().unwrap().must_fit().is_err(), "the page still gets all numbers");
    let failure = w.failure();
    assert!(failure.contains("not enough space: this needs 1.0 GB"), "{failure}");
    assert!(failure.ends_with("Nothing was installed."), "{failure}");
    w.assert_untouched();
    w.free.set(outlook.needed);
    w.install(&Quiet).unwrap();
}

#[test]
fn a_games_folder_that_cannot_be_used_is_said_before_anything_is_written() {
    let w = World::new();
    fs::set_permissions(w.games(), fs::Permissions::from_mode(0o555)).unwrap();
    let failures = [w.failure(), w.outlook().unwrap_err().to_string()];
    fs::set_permissions(w.games(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(failures.iter().all(|f| f.contains("games: it may not be read or changed")), "{failures:?}");
    w.assert_untouched();

    for (root, why) in [("all/gone", "Is its drive missing?"), ("all/games/notes.txt", "Not a directory")] {
        let order = Order { root: w.dir.path().join(root), ..w.order() };
        let failure = w.with_installs(|installs| installs.install(&order, &Quiet)).unwrap_err().to_string();
        assert!(failure.contains(root) && failure.contains(why), "{failure}");
        w.assert_untouched();
    }
}

#[test]
fn an_installer_that_changed_since_it_was_shown_is_refused() {
    let w = World::new();
    let slice = &w.setups[0].slices[1];
    let file = File::options().write(true).open(slice).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::from_secs(5)).unwrap();
    assert_eq!(w.failure(), "The installer changed since you looked at it: setup0-2.bin. Nothing was installed.");
    w.assert_untouched();
}

#[test]
fn a_second_copy_waits_for_the_first() {
    let w = World::new();
    w.put_record(ID, 1, json!("working"));
    put(&w.work(), &complete());
    let there = w.added("before");
    let lock = File::create(w.data().join("installs.lock")).unwrap();
    lock.try_lock().unwrap();
    assert!(w.with_installs(|installs| installs.is_busy()));
    assert!(w.failure().contains("in another window"), "{}", w.failure());
    assert_eq!(w.settle(), [], "clearing up passes over it silently");
    w.put_record(OTHER_ID, 2, json!("placing"));
    let other = |i: &Installs| i.decide(OTHER_ID, Decision::KeepFolder, &Quiet).unwrap_err().to_string();
    assert!(w.with_installs(other).contains("in another window"));
    fs::remove_file(w.data().join(format!("installs/{OTHER_ID}.json"))).unwrap();
    assert_eq!((w.added("held"), w.record()["state"].clone()), (there, json!("working")));
    drop(lock);
    assert!(!w.with_installs(|installs| installs.is_busy()));
    // An install clears up first.
    w.install(&Quiet).unwrap();
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
}

#[test]
fn the_lock_is_held_during_the_whole_install() {
    let w = World::new();
    let steps = Cell::new(0);
    let watch = Meanwhile(|_| {
        assert!(w.with_installs(|installs| installs.is_busy()));
        assert!(w.settle().is_empty());
        steps.set(steps.get() + 1);
    });
    w.install(&watch).unwrap();
    assert!(steps.get() > 20);
}

// ---- what an installer is, compared with what is there

#[test]
fn what_cannot_be_installed_on_its_own_leaves_nothing_behind() {
    let build = |setup: FakeSetup| World::with(&[setup.file("a", b"a").build()]);
    // An `AppId` other than the one in the notes makes the notes unknown before unpacking.
    for is_known in [true, false] {
        let dlc = FakeSetup::gog("55", "More Of It").addon_of(GAME);
        let same = FakeSetup::gog("999", "Old Game").build_id("77");
        let other = FakeSetup::gog("999", "Old Game").build_id("78");
        let unknown = FakeSetup::gog("999", "Old Game").build_id("");
        let same_place = "Old Game is installed already: ";
        for (setup, why) in [
            (dlc, "\"More Of It\" adds to another game. MachineCove cannot do that yet."),
            (same, same_place),
            (unknown, same_place),
            (other, "Another version of Old Game is installed: "),
        ] {
            let w = build(if is_known { setup } else { setup.app_id("777") });
            assert_eq!(w.setups[0].notes.is_some(), is_known);
            let failure = w.failure();
            assert!(failure.starts_with(why) && failure.ends_with("Nothing was installed."), "{failure}");
            w.assert_untouched();
        }
    }
}

#[test]
fn an_interrupted_install_of_the_same_game_is_not_an_installed_one() {
    let w = World::new();
    let mut broken = complete();
    broken.remove("data/Maps/big.dat");
    put(&w.place(), &broken);
    let failure = w.failure();
    assert!(failure.contains("is installed already"), "without a record it counts: {failure}");
    w.put_record(ID, 1, json!("placing"));
    assert_eq!(w.install(&Quiet).unwrap().place, w.games().join(NEXT_NAME));
    assert_eq!(picture(&w.place()), broken);
}

#[test]
fn only_a_folder_with_the_recorded_game_counts_as_installed_by_us() {
    let w = World::new();
    w.install(&Quiet).unwrap();
    let info = w.place().join(format!("goggame-{GAME}.info"));
    fs::write(&info, notes().replace("\"77\"", "\"78\"")).unwrap();
    assert_eq!(w.finished(), [], "another build");
    fs::write(&info, gog_notes("Other", "5", "5", None)).unwrap();
    assert_eq!(w.finished(), [], "another game");
    fs::write(&info, notes()).unwrap();
    assert_eq!(w.finished().len(), 1);
    fs::rename(w.place(), w.games().join("Moved")).unwrap();
    assert_eq!(w.finished(), []);
    assert_eq!((w.settle(), w.records().len()), (vec![], 1), "the record stays");
    // Installed anew after the old one was deleted.
    fs::remove_dir_all(w.games().join("Moved")).unwrap();
    w.install(&Quiet).unwrap();
    assert_eq!((w.finished(), w.records().len()), (vec![(w.place(), now())], 2));
}

// ---- failures in between

#[test]
fn cancel_leaves_nothing_behind() {
    let w = World::new();
    struct Cancel;
    impl Watch for Cancel {
        fn step(&self, step: Step) -> Result<()> {
            assert!(step.can_stop() || step == Step::CleaningUp, "{step:?}");
            let is_far = matches!(step, Step::Unpacking { done, all } if done > all / 2);
            if is_far { Err(Error::new("Cancelled")) } else { Ok(()) }
        }
    }
    assert_eq!(w.install(&Cancel).unwrap_err().to_string(), "Cancelled. Nothing was installed.");
    w.assert_untouched();
    let stops = |step: Step| step.can_stop();
    assert!(stops(Step::Checking) && stops(Step::Writing) && stops(Step::Reading { done: 0, all: 1 }));
    assert!(!stops(Step::Placing) && !stops(Step::CleaningUp));
}

#[test]
fn a_damaged_installer_leaves_nothing_behind() {
    let whole = FakeEntry::new("{app}/whole.dat", b"x").checksum([7; 20]);
    let w = World::with(&[game().entry(FakeEntry { destination: "{app}/bad.dat".into(), ..whole }).build()]);
    let failure = w.failure();
    assert_eq!(failure, "This installer is damaged at bad.dat. Copy it again. Nothing was installed.");
    w.assert_untouched();
}

/// Something else changes the files before they get their name.
#[test]
fn what_was_unpacked_is_looked_at_again() {
    type Change = fn(&Path);
    let changes: [(Change, &str); 6] = [
        (|work| fs::remove_file(work.join("data/nothing")).unwrap(), "data/nothing"),
        (|work| fs::write(work.join("whole.dat"), "short").unwrap(), "whole.dat"),
        (|work| fs::write(work.join("data/new"), "new").unwrap(), "data/new"),
        (|work| fs::create_dir(work.join("new folder")).unwrap(), "new folder"),
        (|work| fs::remove_dir(work.join("empty/inside")).unwrap(), "empty/inside"),
        (
            |work| {
                fs::rename(work.join("play.exe"), work.join("../../outside")).unwrap();
                symlink("../../outside", work.join("play.exe")).unwrap();
            },
            "play.exe",
        ),
    ];
    for (change, name) in changes {
        let w = World::new();
        let was_done = Cell::new(false);
        let watch = Meanwhile(|step| {
            if step == Step::Writing && !was_done.replace(true) {
                let id = w.record()["id"].as_str().unwrap().to_string();
                change(&w.games().join(format!("{WORK_FOLDER}{id}")));
            }
        });
        let failure = w.install(&watch).unwrap_err().to_string();
        assert!(failure.contains(&format!("\"{name}\"")), "{name}: {failure}");
        let _ = fs::remove_file(w.dir.path().join("all/outside"));
        w.assert_untouched();
    }
}

/// Nobody can guess the name, but if it is there, it is not ours.
#[test]
fn a_folder_with_the_very_name_of_the_work_folder_is_not_touched() {
    for is_folder in [true, false] {
        let mut w = World::new();
        let is_made = Cell::new(false);
        let watch = Meanwhile(|_| {
            if w.records().len() == 1 && !is_made.replace(true) {
                let name = format!("{WORK_FOLDER}{}", w.record()["id"].as_str().unwrap());
                if is_folder {
                    write(w.games().join(&name).join("file"), "a stranger's").unwrap();
                } else {
                    symlink("Old Game", w.games().join(&name)).unwrap();
                }
            }
        });
        let failure = w.install(&watch).unwrap_err().to_string();
        assert!(failure.ends_with("Nothing was installed."), "{failure}");
        assert_eq!((w.records(), w.settle()), (vec![], vec![]));
        let added = w.added("afterwards");
        assert_eq!(added.len(), if is_folder { 2 } else { 1 }, "{added:?}");
        w.before = picture(&w.dir.path().join("all"));
    }
}

/// The drive cannot be changed any more, so what is there stays there, and the user hears of it.
#[test]
fn what_could_not_be_cleared_up_is_named_and_goes_next_time() {
    let w = World::new();
    let lock_up = |mode| {
        let id = w.record()["id"].as_str().unwrap().to_string();
        let folder = w.games().join(format!("{WORK_FOLDER}{id}/data/Maps"));
        fs::set_permissions(folder, fs::Permissions::from_mode(mode)).unwrap();
    };
    let watch = Stop {
        meanwhile: &|step| {
            if step == Step::Writing {
                lock_up(0o555)
            }
        },
        ..Stop::new(u32::MAX, How::Fail)
    };
    let failing = Meanwhile(|step| watch.step(step).unwrap());
    struct Second<'a>(&'a dyn Watch, Cell<u32>);
    impl Watch for Second<'_> {
        fn step(&self, step: Step) -> Result<()> {
            self.0.step(step)?;
            self.1.set(self.1.get() + u32::from(step == Step::Writing));
            if step == Step::Writing && self.1.get() == 2 { Err(Error::new("a pretend failure")) } else { Ok(()) }
        }
    }
    let failure = w.install(&Second(&failing, Cell::new(0))).unwrap_err().to_string();
    assert!(failure.starts_with("a pretend failure. The game was not installed, but its unfinished copy is still in "));
    assert!(failure.contains("data/Maps") && failure.contains("it may not be read or changed"), "{failure}");
    let all = w.settle();
    let [Unsettled { what: Case::Trouble(why), .. }] = all.as_slice() else { panic!("{all:?}") };
    assert!(why.contains("it may not be read or changed"), "{why}");
    lock_up(0o755);
    assert_eq!(w.settled(), Case::Unfinished);
    w.assert_untouched();
}

/// Everything after the rename: nothing is deleted, and the next opening finishes it.
#[test]
fn a_failure_after_the_rename_leaves_the_game_there() {
    let mut at = 0;
    let mut after = 0;
    loop {
        let (w, stop) = (World::new(), Stop::new(at, How::Fail));
        let result = w.install(&stop);
        if !stop.was_reached() {
            break;
        }
        if w.place().exists() {
            let failure = result.unwrap_err().to_string();
            assert!(failure.contains("Nothing was deleted") && failure.contains(NAME), "{failure}");
            assert!(w.has_all_or_nothing(NAME, "after the rename"));
            assert_eq!((w.record()["state"].clone(), w.finished()), (json!("placing"), vec![]));
            assert_eq!(w.settled(), Case::Complete);
            assert_eq!(w.finished(), [(w.place(), now())]);
            after += 1;
        }
        at += 1;
    }
    assert!(after >= 2, "before syncing and before the last record: {after}");
}

#[test]
fn a_rename_that_fails_leaves_nothing_behind() {
    let w = World::new();
    let seen = Cell::new(0);
    let watch = Meanwhile(|step| {
        let mode = match step {
            Step::Placing if seen.replace(seen.get() + 1) == 1 => 0o555,
            Step::CleaningUp => 0o755,
            _ => return,
        };
        fs::set_permissions(w.games(), fs::Permissions::from_mode(mode)).unwrap();
    });
    let failure = w.install(&watch).unwrap_err().to_string();
    assert!(failure.contains(NAME) && failure.ends_with("Nothing was installed."), "{failure}");
    w.assert_untouched();
}

/// A drive may report an error for something that it did.
#[test]
fn a_rename_that_may_have_happened_is_not_cleared_up() {
    let w = World::new();
    let seen = Cell::new(0);
    let watch = Meanwhile(|step| {
        if step == Step::Placing && seen.replace(seen.get() + 1) == 1 {
            let id = w.record()["id"].as_str().unwrap().to_string();
            fs::rename(w.games().join(format!("{WORK_FOLDER}{id}")), w.place()).unwrap();
        }
    });
    let failure = w.install(&watch).unwrap_err().to_string();
    assert!(failure.contains("Nothing was deleted"), "{failure}");
    assert!(w.has_all_or_nothing(NAME, "after the error"));
    assert_eq!(w.settled(), Case::Complete);
    assert!(w.has_all_or_nothing(NAME, "settled") && w.finished().len() == 1);
}

// ---- the proof

#[test]
fn stopping_at_any_step_leaves_nothing_or_a_complete_game() {
    hush();
    for how in [How::Fail, How::StopDead] {
        let complete = AtomicU32::new(0);
        let steps = for_every_step(|n| {
            let (w, stop) = (World::new(), Stop::new(n, how));
            let when = format!("{how:?} at {n}");
            let result = stop.run(|watch| w.install(watch));
            if matches!(&result, Some(Ok(_))) {
                assert!(w.has_all_or_nothing(NAME, &when), "{when}: it says that it is done");
            } else if !w.place().exists() {
                assert_eq!(w.finished(), [], "{when}");
            }
            w.settle();
            let is_there = w.has_all_or_nothing(NAME, &when);
            assert_eq!(w.finished().len(), usize::from(is_there), "{when}");
            // A record may stay that waits for a drive, but nothing is left to do.
            for left in w.settle() {
                assert!(left.what == Case::Missing && !is_there, "{when}: {left:?}");
            }
            complete.fetch_add(u32::from(is_there && stop.was_reached()), Ordering::SeqCst);
            // Whatever is left, the game can be installed now.
            if !is_there {
                w.install(&Quiet).unwrap_or_else(|e| panic!("{when}: {e}"));
                assert!(w.has_all_or_nothing(NAME, &when), "{when}");
            }
            stop.was_reached()
        });
        println!("{how:?}: {steps} places, {} of them after the rename", complete.load(Ordering::SeqCst));
        assert!(steps > 25 && complete.into_inner() >= 2, "{how:?}: only {steps} steps");
    }
}

#[test]
fn stopping_again_while_clearing_up_is_no_worse() {
    hush();
    let places = AtomicU32::new(0);
    for how in [How::Fail, How::StopDead] {
        for_every_step(|n| {
            let mut m = 0;
            loop {
                let (w, first, second) = (World::new(), Stop::new(n, How::StopDead), Stop::new(m, how));
                first.run(|watch| w.install(watch));
                let _ = second.run(|watch| w.settle_with(watch));
                let when = format!("dead at {n}, then {how:?} at {m}");
                w.settle();
                let is_there = w.has_all_or_nothing(NAME, &when);
                assert_eq!(w.finished().len(), usize::from(is_there), "{when}");
                if !second.was_reached() {
                    return first.was_reached();
                }
                places.fetch_add(1, Ordering::SeqCst);
                m += 1;
            }
        });
    }
    println!("{} pairs of places", places.load(Ordering::SeqCst));
}

/// The first failure is cleared up at once, and that may be stopped too. Also when the name was just taken.
#[test]
fn stopping_while_a_failure_is_cleared_up_is_no_worse() {
    hush();
    let places = AtomicU32::new(0);
    for (how, is_taken) in [(How::Fail, false), (How::StopDead, false), (How::Fail, true), (How::StopDead, true)] {
        for_every_step(|n| {
            let mut m = n + 1;
            loop {
                let mut w = World::new();
                let (seen, place) = (Cell::new(0), w.place());
                let take = |step| {
                    if is_taken && step == Step::Placing && seen.replace(seen.get() + 1) == 1 {
                        write(place.join("file"), "a stranger's").unwrap();
                    }
                };
                let twice = Twice(Stop { meanwhile: &take, ..Stop::new(n, How::Fail) }, Stop::new(m, how));
                let when = format!("failed at {n}, then {how:?} at {m}, taken: {is_taken}");
                let result = unless_dead(|| w.install(&twice));
                let was_taken = w.place().join("file").exists();
                if was_taken {
                    w.before.insert(format!("games/{NAME}"), None);
                    w.before.insert(format!("games/{NAME}/file"), Some(b"a stranger's".to_vec()));
                }
                let name = if was_taken { NEXT_NAME } else { NAME };
                if let Some(Err(e)) = &result
                    && e.to_string().ends_with("Nothing was installed.")
                {
                    assert!(!w.has_all_or_nothing(name, &when), "{when}");
                }
                for left in w.settle() {
                    if matches!(left.what, Case::Interrupted { copy: Some(_) }) && was_taken {
                        // It stopped before anything could be noted about the name.
                        w.with_installs(|i| i.decide(&left.id, Decision::KeepFolder, &Quiet)).unwrap();
                        w.with_installs(|i| i.decide(&left.id, Decision::RemoveCopy, &Quiet)).unwrap();
                    } else {
                        let is_fine =
                            matches!(left.what, Case::Unfinished | Case::Complete | Case::Missing | Case::Over);
                        assert!(is_fine, "{when}: {left:?}");
                    }
                }
                let is_there = w.has_all_or_nothing(name, &when);
                assert_eq!(w.finished().len(), usize::from(is_there), "{when}");
                if !twice.1.was_reached() {
                    return twice.0.was_reached();
                }
                places.fetch_add(1, Ordering::SeqCst);
                m += 1;
            }
        });
    }
    println!("{} pairs of places in one install", places.load(Ordering::SeqCst));
}

/// The same with the name taken in the last moment. The stranger's folder is never touched. After stopping dead between
/// the two, both folders are there, and that is for the user to decide.
#[test]
fn stopping_while_the_name_is_taken_never_touches_the_other_folder() {
    hush();
    for how in [How::Fail, How::StopDead] {
        let steps = for_every_step(|n| {
            let mut w = World::new();
            let (seen, place) = (Cell::new(0), w.place());
            let take = |step| {
                if step == Step::Placing && seen.replace(seen.get() + 1) == 1 {
                    write(place.join("file"), "a stranger's").unwrap();
                }
            };
            let stop = Stop { meanwhile: &take, ..Stop::new(n, how) };
            let when = format!("{how:?} at {n}");
            let result = stop.run(|watch| w.install(watch));
            if w.place().exists() {
                w.before.insert(format!("games/{NAME}"), None);
                w.before.insert(format!("games/{NAME}/file"), Some(b"a stranger's".to_vec()));
            }
            for left in w.settle() {
                if matches!(left.what, Case::Interrupted { copy: Some(_) }) {
                    assert_eq!((left.place.clone(), how), (w.place(), How::StopDead), "{when}");
                    w.with_installs(|i| i.decide(&left.id, Decision::KeepFolder, &Quiet)).unwrap();
                    w.with_installs(|i| i.decide(&left.id, Decision::RemoveCopy, &Quiet)).unwrap();
                } else {
                    // Never that the other folder is taken for this game.
                    let is_fine = matches!(left.what, Case::Unfinished | Case::Complete | Case::Missing | Case::Over);
                    assert!(is_fine, "{when}: {left:?}");
                }
            }
            let is_there = w.has_all_or_nothing(NEXT_NAME, &when);
            assert!(is_there || !matches!(result, Some(Ok(_))), "{when}");
            stop.was_reached()
        });
        println!("{how:?} with a taken name: {steps} places");
    }
}

// ---- the table of states, each row built by hand

#[test]
fn working_with_a_work_folder_is_cleared_up() {
    let w = World::new();
    w.put_record(ID, 1, json!("working"));
    put(&w.work(), &files().into_iter().map(|(path, contents)| (path.into(), Some(contents))).collect());
    // Links in it are removed and not followed.
    symlink(w.games().join("Old Game"), w.work().join("link")).unwrap();
    assert_eq!(w.settled(), Case::Unfinished);
    w.assert_untouched();
    assert_eq!(w.settle(), [], "a second time");
}

#[test]
fn working_with_both_folders_leaves_the_other_one() {
    let mut w = World::new();
    write(w.place().join("file"), "a stranger's").unwrap();
    w.before = picture(&w.dir.path().join("all"));
    w.put_record(ID, 1, json!("working"));
    put(&w.work(), &complete());
    assert_eq!(w.settled(), Case::Unfinished);
    w.assert_untouched();
}

#[test]
fn placing_with_only_a_work_folder_is_cleared_up() {
    let w = World::new();
    w.put_record(ID, 1, json!("placing"));
    put(&w.work(), &complete());
    assert_eq!(w.settled(), Case::Unfinished);
    w.assert_untouched();
}

#[test]
fn placing_with_a_complete_game_counts() {
    let w = World::new();
    w.put_record(ID, 1, json!("placing"));
    put(&w.place(), &complete());
    assert_eq!(w.finished(), []);
    assert_eq!(w.settled(), Case::Complete);
    assert!(w.has_all_or_nothing(NAME, "settled"));
    assert_eq!((w.finished(), w.settle()), (vec![(w.place(), now())], vec![]));
}

#[test]
fn placing_with_an_incomplete_game_is_for_the_user() {
    type Harm = fn(&Path);
    let harms: [Harm; 4] = [
        |place| fs::remove_file(place.join("data/nothing")).unwrap(),
        |place| fs::write(place.join("whole.dat"), "cut").unwrap(),
        |place| {
            fs::rename(place.join("data"), place.join("../../more/data")).unwrap();
            symlink("../../more/data", place.join("data")).unwrap();
        },
        |place| {
            fs::remove_dir_all(place).unwrap();
            fs::write(place, "a file").unwrap();
        },
    ];
    for harm in harms {
        let w = World::new();
        w.put_record(ID, 1, json!("placing"));
        put(&w.place(), &complete());
        harm(&w.place());
        let there = w.added("before");
        for _ in 0..2 {
            assert_eq!(w.settled(), Case::Interrupted { copy: None });
        }
        assert!(w.decide(Decision::RemoveCopy).is_err(), "there is none");
        assert_eq!((w.added("settled"), w.record()["state"].clone()), (there.clone(), json!("placing")));
        w.decide(Decision::KeepFolder).unwrap();
        assert_eq!((w.added("kept"), w.records()), (there, vec![]));
        assert!(w.decide(Decision::KeepFolder).is_err(), "there is no record any more");
    }
}

/// Where a drive cannot promise to replace nothing, an empty folder takes the name first.
#[test]
fn placing_with_both_folders_is_for_the_user() {
    for is_empty in [true, false] {
        let w = World::new();
        w.put_record(ID, 1, json!("placing"));
        put(&w.work(), &complete());
        put(&w.place(), &if is_empty { Picture::new() } else { complete() });
        let there = w.added("before");
        for _ in 0..2 {
            let Case::Interrupted { copy: Some(copy) } = w.settled() else { panic!("both are there") };
            let bytes = complete().values().flatten().map(|c| c.len() as u64).sum::<u64>();
            assert_eq!((copy.place, copy.bytes), (w.work(), bytes));
        }
        assert!(w.decide(Decision::RemoveCopy).is_err(), "only after the folder is kept");
        assert_eq!(w.added("settled"), there);

        w.decide(Decision::KeepFolder).unwrap();
        assert_eq!((w.added("kept"), w.record()["state"].clone()), (there, json!("decided")));
        for _ in 0..2 {
            assert!(matches!(w.settled(), Case::Leftover(copy) if copy.place == w.work()));
        }
        assert!(w.decide(Decision::KeepFolder).is_err(), "it is decided");
        w.decide(Decision::RemoveCopy).unwrap();
        assert!(!w.work().exists());
        assert_eq!(picture(&w.place()), if is_empty { Picture::new() } else { complete() });
        fs::remove_dir_all(w.place()).unwrap();
        w.assert_untouched();
    }
}

/// The user removed the unfinished copy by hand.
#[test]
fn a_decided_record_goes_with_its_work_folder() {
    let w = World::new();
    w.put_record(ID, 1, json!("decided"));
    put(&w.place(), &complete());
    assert_eq!(w.settled(), Case::Over);
    assert!(w.has_all_or_nothing(NAME, "settled"));
    assert_eq!((w.records(), w.settle()), (vec![], vec![]));
}

#[test]
fn working_with_only_the_other_folder_forgets_the_record() {
    let w = World::new();
    w.put_record(ID, 1, json!("working"));
    put(&w.place(), &complete());
    assert_eq!(w.settled(), Case::Over);
    assert!(w.has_all_or_nothing(NAME, "settled"));
    assert_eq!((w.records(), w.finished()), (vec![], vec![]));
}

/// Neither folder is there: the drive may be missing, with or without the empty folder where it appears.
#[test]
fn a_record_waits_for_its_drive() {
    for state in ["working", "placing", "decided"] {
        let w = World::new();
        w.put_record(ID, 1, json!(state));
        assert_eq!(w.settled(), Case::Missing, "{state}");
        put(&w.work(), &complete());
        let away = w.dir.path().join("away");
        fs::rename(w.games(), &away).unwrap();
        assert_eq!(w.settled(), Case::Missing, "{state}: no folder at all");
        fs::create_dir(w.games()).unwrap();
        assert_eq!(w.settled(), Case::Missing, "{state}: an empty one");
        assert!(w.decide(Decision::KeepFolder).is_err() && w.decide(Decision::RemoveCopy).is_err());
        assert_eq!(w.record()["state"], state);
        fs::remove_dir(w.games()).unwrap();
        fs::rename(&away, w.games()).unwrap();
        assert_ne!(w.settled(), Case::Missing, "{state}: it is back");
        w.added("back again");
    }
}

#[test]
fn finished_records_stay_whatever_becomes_of_the_folder() {
    let w = World::new();
    let at = serde_json::to_value(now()).unwrap();
    w.put_record(ID, 1, json!({ "finished": { "at": at } }));
    assert_eq!((w.finished(), w.settle()), (vec![], vec![]));
    put(&w.place(), &complete());
    assert_eq!((w.finished(), w.settle()), (vec![(w.place(), now())], vec![]));
    assert!(w.decide(Decision::KeepFolder).is_err() && w.decide(Decision::RemoveCopy).is_err());
    assert!(w.has_all_or_nothing(NAME, "settled"));
    assert_eq!(w.records().len(), 1);
}

// ---- more about records

/// An older install of the same name did not come to its end, and its folder was removed by hand since.
#[test]
fn an_older_record_for_the_same_folder_does_not_speak_for_the_new_one() {
    let mut old = complete();
    old.insert("only in the old one".into(), Some(b"old".to_vec()));
    let w = World::new();
    w.put_record_of(ID, 7, json!("placing"), &old);
    w.install(&Quiet).unwrap();
    assert_eq!((w.settle(), w.records().len(), w.finished().len()), (vec![], 1, 1));

    hush();
    for_every_step(|n| {
        let (w, stop) = (World::new(), Stop::new(n, How::StopDead));
        w.put_record_of(ID, 7, json!("placing"), &old);
        stop.run(|watch| w.install(watch));
        let first = w.settle();
        let is_there = w.has_all_or_nothing(NAME, &format!("dead at {n}"));
        // The new folder is never called interrupted because of the old record.
        assert!(first.iter().all(|one| !matches!(one.what, Case::Interrupted { .. })), "dead at {n}: {first:?}");
        for left in w.settle() {
            assert!(!is_there && left.what == Case::Missing, "dead at {n}: {left:?}");
        }
        stop.was_reached()
    });
}

#[test]
fn a_record_that_makes_no_sense_is_left_alone_with_all_it_might_mean() {
    let w = World::new();
    put(&w.work(), &complete());
    let there = w.added("before");
    w.put_record(ID, 1, json!("working"));
    let path = w.data().join(format!("installs/{ID}.json"));
    let good: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let with = |key: &str, value: Value| {
        let mut record = good.clone();
        record[key] = value;
        record.to_string()
    };
    let odd_file = json!([{ "path": "../Old Game/save.dat", "size": 8, "sha256": "" }]);
    for (text, why) in [
        (String::new(), "damaged"),
        (good.to_string()[..200].into(), "damaged"),
        ("[]".into(), "damaged"),
        (with("state", json!("something new")), "damaged"),
        (with("id", json!(OTHER_ID)), "damaged"),
        (with("root", json!("games")), "damaged"),
        (with("name", json!("../games/Old Game")), "damaged"),
        (with("name", json!("")), "damaged"),
        (with("files", odd_file), "damaged"),
        (with("format", json!(2)), "newer version of MachineCove"),
        (json!({ "format": 2 }).to_string(), "newer version of MachineCove"),
    ] {
        fs::write(&path, &text).unwrap();
        let Case::Unreadable(said) = w.settled() else { panic!("{text}") };
        assert!(said.contains(why), "{said}: {text}");
        assert!(w.decide(Decision::KeepFolder).is_err() && w.decide(Decision::RemoveCopy).is_err());
        assert_eq!((fs::read_to_string(&path).unwrap(), w.added("settled")), (text, there.clone()));
    }
    // It does not keep others from being installed.
    w.install(&Quiet).unwrap();
    assert_eq!(w.records().len(), 2);
    for id in ["../settings", "", "x", &ID.to_uppercase()] {
        assert!(w.with_installs(|installs| installs.decide(id, Decision::RemoveCopy, &Quiet)).is_err());
    }
}

#[test]
fn a_link_in_place_of_a_folder_is_not_followed() {
    for state in ["working", "placing", "decided"] {
        let w = World::new();
        w.put_record(ID, 1, json!(state));
        symlink("Old Game", w.work()).unwrap();
        let there = w.added("before");
        assert!(matches!(w.settled(), Case::Trouble(_)), "{state}");
        assert!(w.decide(Decision::RemoveCopy).is_err() && w.decide(Decision::KeepFolder).is_err());
        assert_eq!((w.added("settled"), w.records().len()), (there, 1), "{state}");
    }
}

/// People keep their games folder on another drive and lead there with a link.
#[test]
fn a_games_folder_behind_a_link_is_fine() {
    let w = World::new();
    let link = w.dir.path().join("link");
    symlink(w.games(), &link).unwrap();
    let order = Order { root: link.clone(), ..w.order() };
    let done = w.with_installs(|installs| installs.install(&order, &Quiet)).unwrap();
    assert_eq!((done.place, done.exe), (link.join(NAME), Some(link.join(NAME).join("play.exe"))));
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
}

#[test]
fn files_of_a_game_are_not_private_and_belong_to_one_drive() {
    let w = World::new();
    w.install(&Quiet).unwrap();
    let (place, above) = (w.place().metadata().unwrap(), w.games().metadata().unwrap());
    assert_eq!((place.mode() & 0o777, place.dev()), (0o755, above.dev()));
    let record = w.data().join("installs").join(&w.records()[0]);
    assert_eq!(record.metadata().unwrap().mode() & 0o777, 0o600);
}
