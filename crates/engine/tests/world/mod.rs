//! A pretend world to install games in, and ways to stop an install at any step. Shared by the tests of installing and
//! of deleting installers.
#![allow(dead_code, reason = "each of them uses only a part")]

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
use std::fs;
use std::os::unix::fs::symlink;
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const TITLE: &str = "A Pretend Game";
/// The installer lies in a folder with the game's own name.
pub const NAME: &str = "A Pretend Game (GOG)";
pub const NEXT_NAME: &str = "A Pretend Game (GOG 2)";
pub const GAME: &str = "1234567890";
pub const ID: &str = "0123456789abcdef0123456789abcdef";
pub const OTHER_ID: &str = "fedcba9876543210fedcba9876543210";

pub fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_798_718_400)
}

pub struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// As when a drive is full or a file cannot be written.
    Fail,
    /// As when the power goes. Nothing of the program runs any more.
    StopDead,
}

pub struct Dead;

/// Stops at the given step, counted from zero. Before that, it may do something at each step.
pub struct Stop<'a> {
    pub at: u32,
    pub how: How,
    pub now: Cell<u32>,
    pub meanwhile: &'a dyn Fn(Step),
}

impl Stop<'_> {
    pub fn new(at: u32, how: How) -> Self {
        Self { at, how, now: Cell::new(0), meanwhile: &|_| () }
    }
    pub fn was_reached(&self) -> bool {
        self.now.get() > self.at
    }
    pub fn run<T>(&self, work: impl FnOnce(&dyn Watch) -> T) -> Option<T> {
        unless_dead(|| work(self))
    }
}

/// `None` if it stopped dead.
pub fn unless_dead<T>(work: impl FnOnce() -> T) -> Option<T> {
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
pub struct Twice<'a>(pub Stop<'a>, pub Stop<'a>);

impl Watch for Twice<'_> {
    fn step(&self, step: Step) -> Result<()> {
        self.0.step(step).and(self.1.step(step))
    }
}

/// Does something at every step, and never stops.
pub struct Meanwhile<F>(pub F);

impl<F: Fn(Step)> Watch for Meanwhile<F> {
    fn step(&self, step: Step) -> Result<()> {
        (self.0)(step);
        Ok(())
    }
}

/// Everything below a folder: files with their contents, links with their targets, and folders.
pub type Picture = BTreeMap<String, Option<Vec<u8>>>;

pub fn picture(top: &Path) -> Picture {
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
pub fn noise(length: usize) -> Vec<u8> {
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
pub fn files() -> [(&'static str, Vec<u8>); 5] {
    [
        ("play.exe", FakeExe::gui().build()),
        ("data/Maps/big.dat", noise(9000)),
        ("data/Maps/small.dat", b"small".to_vec()),
        ("data/nothing", Vec::new()),
        ("whole.dat", b"stored whole".to_vec()),
    ]
}

pub fn notes() -> String {
    gog_notes(TITLE, GAME, GAME, Some(("play.exe", "", "")))
}

pub fn game() -> FakeSetup {
    let setup = FakeSetup::gog(GAME, TITLE).part_size(4000).folder("{app}/empty/inside").info(&notes());
    files().iter().fold(setup, |setup, (path, contents)| match *path {
        "whole.dat" => setup.entry(FakeEntry::new("{app}/whole.dat", contents)),
        path => setup.file(path, contents),
    })
}

/// An installer in two slices, built only once.
pub fn built() -> &'static Built {
    static BUILT: OnceLock<Built> = OnceLock::new();
    BUILT.get_or_init(|| {
        let built = game().in_slices(8000).build();
        assert_eq!(built.slices.len(), 2);
        built
    })
}

pub fn complete() -> Picture {
    let mut all: Picture = files().into_iter().map(|(path, contents)| (path.into(), Some(contents))).collect();
    all.insert(format!("goggame-{GAME}.info"), Some(notes().into_bytes()));
    all.extend(["data", "data/Maps", "empty", "empty/inside"].map(|folder| (folder.into(), None)));
    all
}

/// The files as a record lists them.
pub fn listed(all: &Picture) -> Value {
    let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let files = all.iter().filter_map(|(path, contents)| Some((path, contents.as_ref()?)));
    files.map(|(path, c)| json!({ "path": path, "size": c.len(), "sha256": hex(&Sha256::digest(c)) })).collect()
}

pub fn put(folder: &Path, all: &Picture) {
    fs::create_dir_all(folder).unwrap();
    for (path, contents) in all {
        match contents {
            Some(contents) => write(folder.join(path), contents).unwrap(),
            None => fs::create_dir_all(folder.join(path)).unwrap(),
        }
    }
}

pub struct World {
    pub dir: tempfile::TempDir,
    pub folders: Vec<PathBuf>,
    pub setups: Vec<Setup>,
    pub free: Cell<u64>,
    pub delete_installers: Cell<bool>,
    /// What the games folders held before.
    pub before: Picture,
}

impl World {
    /// A game that was there before, a folder with the wanted name that holds the installer, and other things.
    pub fn new() -> Self {
        Self::with(&[built().clone()])
    }

    pub fn with(installers: &[Built]) -> Self {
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
        Self { dir, folders, setups, free: Cell::new(u64::MAX), delete_installers: Cell::new(false), before }
    }

    pub fn games(&self) -> PathBuf {
        self.folders[0].clone()
    }

    pub fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    pub fn order(&self) -> Order {
        let wants = Wants { language: "en-US".into(), bits: B64 };
        Order {
            setups: self.setups.clone(),
            root: self.games(),
            wants,
            delete_installers: self.delete_installers.get(),
        }
    }

    pub fn with_installs<T>(&self, f: impl FnOnce(&Installs) -> T) -> T {
        let (data, free) = (self.data(), |_: &Path| Ok(self.free.get()));
        f(&Installs { data: &data, folders: &self.folders, free: &free, now: &now })
    }

    pub fn install(&self, watch: &dyn Watch) -> Result<Done> {
        self.with_installs(|installs| installs.install(&self.order(), watch))
    }

    /// The files of all installers.
    pub fn installers(&self) -> Vec<PathBuf> {
        self.setups.iter().flat_map(|setup| &setup.stamp).map(|stamp| stamp.path.clone()).collect()
    }

    /// Does not expect installer files any more that are gone, and says how many those are.
    pub fn forget_deleted(&mut self) -> usize {
        let top = self.dir.path().join("all");
        let gone = self.installers().into_iter().filter(|path| path.symlink_metadata().is_err());
        // One that has its name through a link is known by the other one.
        let names = gone.filter_map(|path| Some(path.strip_prefix(&top).ok()?.to_str().unwrap().to_string()));
        names.filter(|name| self.before.remove(name).is_some()).count()
    }

    #[track_caller]
    pub fn failure(&self) -> String {
        self.install(&Quiet).expect_err("an error").to_string()
    }

    pub fn outlook(&self) -> Result<Outlook> {
        self.with_installs(|installs| installs.outlook(&self.order()))
    }

    pub fn settle(&self) -> Vec<Unsettled> {
        self.settle_with(&Quiet).unwrap()
    }

    pub fn settle_with(&self, watch: &dyn Watch) -> Result<Vec<Unsettled>> {
        self.with_installs(|installs| installs.settle(watch))
    }

    /// What settling finds, when there is only one thing to find. Looking alone has to find the same.
    #[track_caller]
    pub fn settled(&self) -> Case {
        let seen = self.with_installs(|installs| installs.look()).unwrap();
        let mut all = self.settle();
        assert_eq!(seen, all);
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0).what
    }

    pub fn decide(&self, decision: Decision) -> Result<()> {
        self.with_installs(|installs| installs.decide(ID, decision, &Quiet))
    }

    pub fn finished(&self) -> Vec<(PathBuf, SystemTime)> {
        let all = self.with_installs(|installs| installs.finished()).unwrap();
        all.into_iter().map(|one| (one.place, one.at)).collect()
    }

    /// The names of all records.
    pub fn records(&self) -> Vec<String> {
        let Ok(entries) = fs::read_dir(self.data().join("installs")) else { return Vec::new() };
        let mut all: Vec<String> = entries.map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        all.sort();
        all
    }

    pub fn record(&self) -> Value {
        let names = self.records();
        assert_eq!(names.len(), 1, "{names:?}");
        serde_json::from_slice(&fs::read(self.data().join("installs").join(&names[0])).unwrap()).unwrap()
    }

    /// Writes a record by hand, for an install of the whole game under [`NAME`] from the installers that are there.
    pub fn put_record(&self, id: &str, number: u64, state: Value) {
        self.put_record_of(id, number, state, &complete());
    }

    pub fn put_record_of(&self, id: &str, number: u64, state: Value, files: &Picture) {
        let record = json!({
            "format": 1, "id": id, "number": number, "state": state, "root": self.games(), "name": NAME,
            "title": TITLE, "language": "en-US", "files": listed(files), "installers": self.stamps(),
            "products": [{ "id": GAME, "version": "1.0", "build": "77", "has_notes": true }],
        });
        write(self.data().join(format!("installs/{id}.json")), record.to_string()).unwrap();
    }

    /// The files of all installers in the order in which they are deleted, as a record lists them.
    pub fn stamps(&self) -> Value {
        json!(self.setups.iter().flat_map(|setup| &setup.stamp).rev().collect::<Vec<_>>())
    }

    pub fn work(&self) -> PathBuf {
        self.games().join(format!("{WORK_FOLDER}{ID}"))
    }

    pub fn place(&self) -> PathBuf {
        self.games().join(NAME)
    }

    /// Nothing at all was written, not even a record.
    #[track_caller]
    pub fn assert_untouched(&self) {
        assert!(self.added("refused").is_empty(), "{:?}", self.added("refused").keys());
        assert_eq!(self.records(), [""; 0]);
    }

    /// What is in the games folders now and was not there before. Everything that was there has to be as it was.
    #[track_caller]
    pub fn added(&self, when: &str) -> Picture {
        let mut now = picture(&self.dir.path().join("all"));
        for (path, contents) in &self.before {
            assert!(now.remove(path).as_ref() == Some(contents), "{when}: {path} was touched");
        }
        now
    }

    /// Whether the game is there. It must be complete then, and nothing else may be new.
    #[track_caller]
    pub fn has_all_or_nothing(&self, name: &str, when: &str) -> bool {
        let added = self.added(when);
        let above = format!("games/{name}");
        let expected = complete().into_iter().map(|(path, contents)| (format!("{above}/{path}"), contents));
        let expected: Picture = expected.chain([(above.clone(), None)]).collect();
        assert!(added.is_empty() || added == expected, "{when}: {:?}", added.keys());
        !added.is_empty()
    }
}

/// Runs the test for each step until there are no more, on several threads.
pub fn for_every_step(test: impl Fn(u32) -> bool + Sync) -> u32 {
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
pub fn hush() {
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
