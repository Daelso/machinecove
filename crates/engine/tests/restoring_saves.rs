//! A restore may fail or stop dead at any moment. Whatever happens, the saves are the old or the new ones
//! afterwards, and nothing that was ever there is lost.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::saves::{Kind, Place, Root};
use machinecove_engine::control::Playing;
use machinecove_engine::saves::look::Roots;
use machinecove_engine::saves::restore::{GivenUp, Job, Restored, Settled, give_up, restore, settle};
use machinecove_engine::saves::store::{self, Backup, Order, Sort, Spot};
use machinecove_engine::saves::{Step, Watch};
use machinecove_engine::{Error, Result};
use machinecove_testkit::write;
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::symlink;
use std::panic::{AssertUnwindSafe, catch_unwind, panic_any};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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

/// Stops at the given step, counted from zero.
struct Stop {
    at: u32,
    how: How,
    now: Cell<u32>,
}

impl Stop {
    fn new(at: u32, how: How) -> Self {
        Self { at, how, now: Cell::new(0) }
    }
    fn was_reached(&self) -> bool {
        self.now.get() > self.at
    }
    /// `None` if it stopped dead.
    fn run<T>(&self, work: impl FnOnce(&dyn Watch) -> T) -> Option<T> {
        match catch_unwind(AssertUnwindSafe(|| work(self))) {
            Ok(done) => Some(done),
            Err(e) if e.is::<Dead>() => None,
            Err(e) => std::panic::resume_unwind(e),
        }
    }
}

impl Watch for Stop {
    fn step(&self, _: Step) -> Result<()> {
        let now = self.now.get();
        self.now.set(now + 1);
        match self.how {
            _ if now != self.at => Ok(()),
            How::Fail => Err(Error::new("a pretend failure")),
            How::StopDead => panic_any(Dead),
        }
    }
}

type Picture = BTreeMap<String, Option<String>>;

struct World {
    dir: tempfile::TempDir,
    roots: Roots,
    places: Vec<Place>,
    spot: Spot,
    playing: RefCell<Playing>,
    clock: Cell<u64>,
    /// The saves in the backup, and those that are there now.
    backup: Backup,
    then: Picture,
    now: Picture,
}

fn places() -> Vec<Place> {
    let place = |root, path: &str, kind| Place { root, path: path.into(), kind };
    vec![
        place(Root::Game, "Saves", Kind::Folder),
        place(Root::Game, "saves/*.sav", Kind::Pattern),
        place(Root::Proton, "users/me/Ox/*.dat", Kind::Pattern),
    ]
}

/// Everything below a folder: files with their contents, and folders.
fn picture(top: &Path) -> Picture {
    let mut all = Picture::new();
    let mut open = vec![top.to_path_buf()];
    while let Some(folder) = open.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.strip_prefix(top).unwrap().to_str().unwrap().to_string();
            if path.is_symlink() {
                all.insert(name, Some(format!("link to {}", fs::read_link(&path).unwrap().display())));
            } else if path.is_dir() {
                all.insert(name, None);
                open.push(path);
            } else {
                all.insert(name, Some(fs::read_to_string(&path).unwrap()));
            }
        }
    }
    all
}

impl World {
    fn new() -> Self {
        // In memory, because every restore waits for the disk several times.
        let dir = tempfile::tempdir_in("/dev/shm").or_else(|_| tempfile::tempdir()).unwrap();
        let (proton, game) = (dir.path().join("roots/drive_c"), dir.path().join("roots/Ox"));
        let roots = Roots { proton: Some(proton.clone()), game: Some(game.clone()) };
        let spot = Spot::own(&dir.path().join("data"));
        let ours = |path: &str, text: &str| write(game.join(path), text).unwrap();
        ours("ox.exe", "program");
        ours("Saves/same.sav", "same");
        ours("Saves/changed.sav", "changed, then");
        ours("Saves/only-then.sav", "only then");
        ours("Saves/Case.sav", "case, then");
        ours("Saves/slots/1.txt", "slot, then");
        fs::create_dir_all(game.join("Saves/empty then")).unwrap();
        write(proton.join("users/me/Ox/p.dat"), "proton, then").unwrap();
        write(proton.join("users/me/Ox/notes.txt"), "not a save").unwrap();
        let mut w = Self {
            dir,
            roots,
            places: places(),
            spot,
            playing: RefCell::new(Playing::No),
            clock: Cell::new(1_798_718_400),
            backup: Backup { file: PathBuf::new(), sort: Sort::Own, bytes: 0, details: None },
            then: Picture::new(),
            now: Picture::new(),
        };
        w.backup = w.back_up(Sort::Own);
        w.then = picture(&w.top());
        ours("Saves/changed.sav", "changed, now, and longer");
        fs::remove_file(game.join("Saves/only-then.sav")).unwrap();
        ours("Saves/only-now.sav", "only now");
        fs::remove_file(game.join("Saves/Case.sav")).unwrap();
        ours("Saves/CASE.SAV", "case, now");
        fs::remove_dir_all(game.join("Saves/slots")).unwrap();
        fs::remove_dir(game.join("Saves/empty then")).unwrap();
        fs::create_dir_all(game.join("Saves/empty now")).unwrap();
        ours("Saves/deep/er/x.txt", "deep, now");
        write(proton.join("users/me/Ox/p.dat"), "proton, now").unwrap();
        w.now = picture(&w.top());
        w
    }

    /// Other places, and nothing in them yet. The game may have been installed inside its Proton data.
    fn with_places(places: Vec<Place>, is_nested: bool) -> Self {
        let mut w = Self::new();
        fs::remove_dir_all(w.dir.path()).unwrap();
        let proton = w.top().join("drive_c");
        let game = if is_nested { proton.join("Program Files/Ox") } else { w.top().join("Ox") };
        fs::create_dir_all(&proton).unwrap();
        fs::create_dir_all(&game).unwrap();
        w.roots = Roots { proton: Some(proton), game: Some(game) };
        (w.places, w.then, w.now) = (places, Picture::new(), Picture::new());
        w
    }

    fn top(&self) -> PathBuf {
        self.dir.path().join("roots")
    }

    fn game(&self) -> PathBuf {
        self.roots.game.clone().unwrap()
    }

    fn time(&self) -> SystemTime {
        self.clock.set(self.clock.get() + 60);
        UNIX_EPOCH + Duration::from_secs(self.clock.get())
    }

    fn back_up(&self, sort: Sort) -> Backup {
        let trees = self.roots.open().unwrap();
        let haul = trees.collect(&self.places, &Quiet).unwrap();
        let order = Order {
            trees: &trees,
            haul: &haul,
            places: &self.places,
            app_id: 7,
            title: "Ox",
            account: 22,
            sort,
            now: self.time(),
            free: &|_| Ok(u64::MAX),
        };
        store::make(&self.spot, &order, &Quiet).unwrap()
    }

    fn with_job<T>(&self, f: impl FnOnce(&Job) -> T) -> T {
        let journals = self.dir.path().join("data/restores");
        f(&Job {
            roots: &self.roots,
            app_id: 7,
            title: "Ox",
            account: 22,
            spot: &self.spot,
            own_spot: &self.spot,
            spots: &[],
            journals: &journals,
            agreed: &self.places,
            playing: &|| *self.playing.borrow(),
            free: &|_| Ok(u64::MAX),
            now: self.time(),
        })
    }

    fn restore(&self, watch: &dyn Watch) -> Result<Restored> {
        self.with_job(|job| restore(job, &self.backup.file, watch))
    }

    fn settle(&self, watch: &dyn Watch) -> Result<Settled> {
        self.with_job(|job| settle(job, watch))
    }

    fn journal(&self) -> bool {
        self.dir.path().join("data/restores/7.json").exists()
    }

    fn write(&self, path: &str, text: &str) {
        write(self.game().join(path), text).unwrap();
    }

    /// All contents that are in place, moved aside, or in a backup that can be used. Unpacked files that are not in
    /// place yet do not count: they are copies, and may be unfinished.
    fn known(&self) -> Vec<String> {
        let there = picture(&self.top()).into_iter().filter(|(path, _)| !path.contains("/put/"));
        let mut all: Vec<String> = there.filter_map(|(_, text)| text).collect();
        for backup in self.spot.list(7).unwrap() {
            store::check(&backup.file, &Quiet).unwrap();
            let mut zip = zip::ZipArchive::new(fs::File::open(&backup.file).unwrap()).unwrap();
            for i in 0..zip.len() {
                all.push(std::io::read_to_string(zip.by_index(i).unwrap()).unwrap());
            }
        }
        all
    }

    fn assert_nothing_is_lost(&self, more: &[&str], when: &str) {
        let known = self.known();
        let ever = self.then.values().chain(self.now.values()).flatten().map(String::as_str);
        for text in ever.chain(more.iter().copied()) {
            assert!(known.iter().any(|k| k == text), "{when}: \"{text}\" is lost");
        }
    }

    fn assert_old_or_new(&self, when: &str) {
        let there = picture(&self.top());
        assert!(there == self.now || there == self.then, "{when}: a mix\n{there:#?}");
        assert!(!self.journal(), "{when}: the journal is still there");
    }
}

#[test]
fn a_restore_brings_back_exactly_what_was_there() {
    let w = World::new();
    let done = w.restore(&Quiet).unwrap();
    assert_eq!(picture(&w.top()), w.then);
    w.assert_old_or_new("afterwards");
    w.assert_nothing_is_lost(&[], "afterwards");
    let safety = done.safety.unwrap();
    let listed = w.spot.list(7).unwrap();
    assert_eq!((listed.len(), listed[0].sort, &listed[0].file), (2, Sort::Safety, &safety));
    assert!(done.found.is_none() && done.is_clean);
    // The times are those of the backup, because games sort saves by them.
    let details = w.backup.details.as_ref().unwrap();
    for file in &details.files {
        let path = w.roots.path(file.root).unwrap().join(&file.path);
        assert_eq!(path.metadata().unwrap().modified().unwrap(), file.time(), "{}", file.path);
    }
    // And back again.
    w.with_job(|job| restore(job, &safety, &Quiet)).unwrap();
    assert_eq!(picture(&w.top()), w.now);
}

#[test]
fn nothing_there_now_means_no_safety_copy() {
    let w = World::new();
    fs::remove_dir_all(w.game().join("Saves")).unwrap();
    fs::remove_file(w.top().join("drive_c/users/me/Ox/p.dat")).unwrap();
    assert_eq!(w.restore(&Quiet).unwrap().safety, None);
    assert_eq!(picture(&w.top()), w.then);
}

#[test]
fn only_the_oldest_safety_copies_go() {
    let w = World::new();
    let mut first = None;
    for _ in 0..7 {
        let made = w.restore(&Quiet).unwrap().safety.unwrap();
        first.get_or_insert(made);
    }
    let all = w.spot.list(7).unwrap();
    assert_eq!(all.iter().filter(|b| b.sort == Sort::Safety).count(), 5);
    assert!(w.backup.file.exists() && !first.unwrap().exists());
}

/// Runs the test for each step until there are no more, on several threads.
fn for_every_step(test: impl Fn(u32) -> bool + Sync) -> u32 {
    let next = std::sync::atomic::AtomicU32::new(0);
    let end = std::sync::atomic::AtomicU32::new(u32::MAX);
    std::thread::scope(|scope| {
        for _ in 0..8 {
            scope.spawn(|| {
                loop {
                    let n = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    if n >= end.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    if !test(n) {
                        end.fetch_min(n, std::sync::atomic::Ordering::SeqCst);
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

#[test]
fn stopping_at_any_step_never_loses_or_mixes_saves() {
    hush();
    for how in [How::Fail, How::StopDead] {
        let steps = for_every_step(|n| {
            let (w, stop) = (World::new(), Stop::new(n, how));
            let when = format!("{how:?} at {n}");
            let result = stop.run(|watch| w.restore(watch));
            w.assert_nothing_is_lost(&[], &when);
            if let Some(Err(_)) = &result {
                assert_eq!(picture(&w.top()), w.now, "{when}: a failure puts the old saves back at once");
            }
            w.settle(&Quiet).unwrap();
            w.assert_old_or_new(&when);
            w.assert_nothing_is_lost(&[], &when);
            assert_eq!(w.settle(&Quiet).unwrap(), Settled::Nothing);
            stop.was_reached()
        });
        assert!(steps > 40, "{how:?}: only {steps} steps");
    }
}

#[test]
fn stopping_again_while_putting_back_is_no_worse() {
    hush();
    for how in [How::Fail, How::StopDead] {
        for_every_step(|n| {
            let mut m = 0;
            loop {
                let (w, first, second) = (World::new(), Stop::new(n, How::StopDead), Stop::new(m, how));
                first.run(|watch| w.restore(watch));
                let _ = second.run(|watch| w.settle(watch));
                let when = format!("dead at {n}, then {how:?} at {m}");
                w.assert_nothing_is_lost(&[], &when);
                w.settle(&Quiet).unwrap();
                w.assert_old_or_new(&when);
                w.assert_nothing_is_lost(&[], &when);
                if !second.was_reached() {
                    return first.was_reached();
                }
                m += 1;
            }
        });
    }
}

#[test]
fn playing_after_an_interruption_is_kept_as_a_backup() {
    hush();
    for_every_step(|n| {
        let (w, stop) = (World::new(), Stop::new(n, How::StopDead));
        stop.run(|watch| w.restore(watch));
        let when = format!("dead at {n}, then played");
        let was_open = w.journal();
        w.write("Saves/same.sav", "same, played");
        w.write("Saves/new.sav", "new, played");
        let _ = fs::remove_file(w.game().join("Saves/changed.sav"));
        let played = picture(&w.top());
        // What the game deleted itself is only expected if the restore had a copy of it by then.
        let before = w.known();
        let settled = w.settle(&Quiet).unwrap();
        let after = w.known();
        for text in &before {
            assert!(after.contains(text), "{when}: \"{text}\" is lost");
        }
        assert!(!w.journal(), "{when}");
        if let Settled::PutBack { found } = settled {
            assert_eq!(picture(&w.top()), w.now, "{when}");
            let found = w.spot.list(7).unwrap().into_iter().find(|b| Some(&b.file) == found.as_ref()).unwrap();
            assert_eq!(found.sort, Sort::Found);
        } else if !was_open {
            assert_eq!(picture(&w.top()), played, "{when}: nothing was open, so nothing is touched");
        } else {
            // The restore counted already, or had not begun. What was played stays in place.
            let there = picture(&w.top());
            assert_eq!(there["Ox/Saves/new.sav"].as_deref(), Some("new, played"), "{when}");
        }
        stop.was_reached()
    });
}

#[test]
fn progress_made_while_unpacking_stops_the_restore() {
    // The game was started and closed again, at every step before the swap.
    for_every_step(|n| {
        struct Play<'a>(&'a World, u32, Cell<u32>, Cell<bool>);
        impl Watch for Play<'_> {
            fn step(&self, step: Step) -> Result<()> {
                let now = self.2.replace(self.2.get() + 1);
                if now == self.1 && step.can_stop() {
                    self.0.write("Saves/changed.sav", "played meanwhile");
                    self.3.set(true);
                }
                Ok(())
            }
        }
        let w = World::new();
        let play = Play(&w, n, Cell::new(0), Cell::new(false));
        let result = w.restore(&play);
        let when = format!("played at {n}");
        let known = w.known();
        let has_played = play.2.get() > n;
        if result.is_err() {
            let there = picture(&w.top());
            assert_eq!(there["Ox/Saves/changed.sav"].as_deref(), Some("played meanwhile"), "{when}");
            assert_eq!(there.len(), w.now.len(), "{when}: everything else is as before");
        } else {
            assert_eq!(picture(&w.top()), w.then, "{when}");
        }
        assert!(!w.journal() && known.iter().any(|k| k == "only now"), "{when}");
        assert!(!play.3.get() || known.iter().any(|k| k == "played meanwhile"), "{when}: progress is lost");
        has_played
    });
}

#[test]
fn what_a_game_writes_at_the_last_moment_is_kept() {
    /// Writes to a file that was already moved aside, as a program that has it open would.
    struct Late<'a>(&'a World, Cell<bool>);
    impl Watch for Late<'_> {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::CleaningUp && !self.1.replace(true) {
                let work = fs::read_dir(self.0.game()).unwrap().map(|e| e.unwrap().path());
                let work = work.into_iter().find(|p| p.to_str().unwrap().contains(".machinecove-restore-")).unwrap();
                for file in fs::read_dir(work.join("out")).unwrap() {
                    let file = file.unwrap().path();
                    if fs::read_to_string(&file).unwrap() == "only now" {
                        fs::write(&file, "only now, and later").unwrap();
                    }
                }
            }
            Ok(())
        }
    }
    let w = World::new();
    let done = w.restore(&Late(&w, Cell::new(false))).unwrap();
    assert!(done.found.is_some() && done.is_clean);
    w.assert_old_or_new("afterwards");
    w.assert_nothing_is_lost(&["only now, and later"], "afterwards");
}

#[test]
fn a_running_game_is_left_alone() {
    for playing in [Playing::Yes, Playing::Unknown] {
        let w = World::new();
        *w.playing.borrow_mut() = playing;
        assert!(w.restore(&Quiet).is_err());
        assert_eq!((picture(&w.top()), w.spot.list(7).unwrap().len()), (w.now.clone(), 1));
    }
}

#[test]
fn a_game_that_starts_meanwhile_is_never_restored_under() {
    struct Starts<'a>(&'a World, u32, Cell<u32>);
    impl Watch for Starts<'_> {
        fn step(&self, _: Step) -> Result<()> {
            if self.2.replace(self.2.get() + 1) == self.1 {
                *self.0.playing.borrow_mut() = Playing::Yes;
            }
            Ok(())
        }
    }
    for_every_step(|n| {
        let w = World::new();
        let starts = Starts(&w, n, Cell::new(0));
        let result = w.restore(&starts);
        let there = picture(&w.top());
        let when = format!("started at {n}");
        match result {
            Err(_) => assert_eq!(there, w.now, "{when}"),
            Ok(done) if done.is_clean => assert_eq!(there, w.then, "{when}"),
            // The clean-up waits, because the game may still write to what was moved.
            Ok(_) => {
                assert!(w.journal(), "{when}");
                assert!(matches!(w.settle(&Quiet).unwrap(), Settled::Waiting(_)), "{when}");
                assert_eq!(picture(&w.top()), there, "{when}");
                *w.playing.borrow_mut() = Playing::No;
                assert!(matches!(w.settle(&Quiet).unwrap(), Settled::Finished { .. }), "{when}");
                assert_eq!(picture(&w.top()), w.then, "{when}");
            }
        }
        starts.2.get() > n
    });
}

/// Interrupts a restore in the middle of the swap, when the old files are aside and none of the backup is in place.
fn half_swapped() -> World {
    swapped_until(7)
}

fn swapped_until(step: u32) -> World {
    hush();
    struct Middle(u32, Cell<u32>);
    impl Watch for Middle {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping && self.1.replace(self.1.get() + 1) == self.0 {
                panic_any(Dead);
            }
            Ok(())
        }
    }
    let w = World::new();
    let ended = catch_unwind(AssertUnwindSafe(|| w.restore(&Middle(step, Cell::new(0)))));
    assert!(ended.is_err() && w.journal());
    w
}

#[test]
fn putting_back_waits_for_a_missing_drive() {
    let w = half_swapped();
    let (game, away) = (w.game(), w.dir.path().join("away"));
    let half = picture(&w.top());
    fs::rename(&game, &away).unwrap();
    for _ in 0..2 {
        let Settled::Waiting(why) = w.settle(&Quiet).unwrap() else { panic!() };
        assert!(why.contains("Ox"), "{why}");
        // An empty folder where the drive was does not fool it.
        fs::create_dir_all(&game).unwrap();
    }
    assert!(w.journal() && fs::read_dir(&game).unwrap().next().is_none());
    assert!(w.restore(&Quiet).is_err(), "nothing new before the old is settled");
    fs::remove_dir(&game).unwrap();
    fs::rename(&away, &game).unwrap();
    assert_eq!(picture(&w.top()), half);
    assert!(matches!(w.settle(&Quiet).unwrap(), Settled::PutBack { found: None }));
    w.assert_old_or_new("after the drive came back");
}

#[test]
fn a_game_folder_that_was_moved_is_found_again() {
    let mut w = half_swapped();
    let moved = w.top().join("Moved");
    fs::rename(w.game(), &moved).unwrap();
    w.roots.game = Some(moved.clone());
    assert!(matches!(w.settle(&Quiet).unwrap(), Settled::PutBack { .. }));
    let there = fs::read_to_string(moved.join("Saves/changed.sav")).unwrap();
    assert_eq!((there.as_str(), w.journal()), ("changed, now, and longer", false));
}

#[test]
fn a_file_missing_from_the_work_folder_comes_from_the_safety_copy() {
    let w = half_swapped();
    let work = fs::read_dir(w.game()).unwrap().map(|e| e.unwrap().path());
    let work = work.into_iter().find(|p| p.to_str().unwrap().contains(".machinecove-restore-")).unwrap();
    for file in fs::read_dir(work.join("out")).unwrap() {
        fs::remove_file(file.unwrap().path()).unwrap();
    }
    assert!(matches!(w.settle(&Quiet).unwrap(), Settled::PutBack { .. }));
    w.assert_old_or_new("afterwards");
}

#[test]
fn putting_back_keeps_what_was_restored_if_its_backup_is_gone() {
    // Four files of the backup are in place, and nothing else has a copy of them any more.
    let w = swapped_until(13);
    fs::remove_file(&w.backup.file).unwrap();
    let before = w.known();
    assert!(before.iter().any(|text| text.ends_with(", then")), "{before:?}");
    let Settled::PutBack { found } = w.settle(&Quiet).unwrap() else { panic!() };
    let after = w.known();
    assert!(found.is_some() && before.iter().all(|text| after.contains(text)), "{before:?}\n{after:?}");
    w.assert_old_or_new("afterwards");
}

#[test]
fn a_damaged_journal_stops_everything_for_this_game() {
    let w = half_swapped();
    let half = picture(&w.top());
    fs::write(w.dir.path().join("data/restores/7.json"), "{").unwrap();
    assert!(w.settle(&Quiet).is_err() && w.restore(&Quiet).is_err());
    assert_eq!(picture(&w.top()), half);
}

fn refused(w: &World, word: &str) {
    let before = picture(&w.top());
    let e = w.restore(&Quiet).unwrap_err();
    assert!(e.0.contains(word), "{e}");
    assert_eq!(picture(&w.top()), before);
    assert!(!w.journal() && w.spot.list(7).unwrap().len() == 1, "{word}");
}

#[test]
fn a_restore_that_cannot_work_is_refused_before_anything_happens() {
    let mut w = World::new();
    w.roots.proton = None;
    refused(&w, "Start");

    let mut w = World::new();
    w.roots.game = None;
    refused(&w, "folder");

    let w = World::new();
    fs::write(&w.backup.file, "not a zip").unwrap();
    refused(&w, "damaged");

    let w = World::new();
    let e = w.with_job(|job| restore(&Job { app_id: 8, ..*job }, &w.backup.file, &Quiet)).unwrap_err();
    assert!(e.0.contains("another game"), "{e}");
    let e = w.with_job(|job| restore(&Job { agreed: &places()[1..], ..*job }, &w.backup.file, &Quiet)).unwrap_err();
    assert!(e.0.contains("other folders"), "{e}");
    let e = w.with_job(|job| restore(&Job { free: &|_| Ok(1000), ..*job }, &w.backup.file, &Quiet)).unwrap_err();
    assert!(e.0.contains("space") && picture(&w.top()) == w.now, "{e}");
}

#[test]
fn links_on_the_way_are_refused_and_others_stay() {
    let w = World::new();
    let outside = w.dir.path().join("outside");
    write(outside.join("1.txt"), "outside").unwrap();
    symlink(&outside, w.game().join("Saves/slots")).unwrap();
    refused(&w, "slots");
    assert_eq!(fs::read_to_string(outside.join("1.txt")).unwrap(), "outside");

    let w = World::new();
    symlink("/nowhere", w.game().join("Saves/other link")).unwrap();
    w.restore(&Quiet).unwrap();
    let mut there = picture(&w.top());
    assert!(there.remove("Ox/Saves/other link").is_some());
    assert_eq!(there, w.then);

    // Something else has the name of a file to restore.
    let w = World::new();
    fs::create_dir(w.game().join("Saves/only-then.sav")).unwrap();
    refused(&w, "only-then.sav");
}

#[test]
fn letter_case_of_folders_follows_what_is_there() {
    // There is one folder that differs only in case: it is used.
    let w = World::new();
    write(w.game().join("Saves/SLOTS/2.txt"), "two").unwrap();
    w.restore(&Quiet).unwrap();
    let there = picture(&w.top());
    assert_eq!(there["Ox/Saves/SLOTS/1.txt"].as_deref(), Some("slot, then"));
    assert!(!there.contains_key("Ox/Saves/slots") && !there.contains_key("Ox/Saves/SLOTS/2.txt"));

    // Several, and none is exact.
    let w = World::new();
    for name in ["SLOTS", "Slots"] {
        fs::create_dir(w.game().join("Saves").join(name)).unwrap();
    }
    refused(&w, "Slots");
    // The exact one wins.
    fs::create_dir(w.game().join("Saves/slots")).unwrap();
    w.restore(&Quiet).unwrap();
    assert!(picture(&w.top()).contains_key("Ox/Saves/slots/1.txt"));
}

#[test]
fn two_spellings_of_a_folder_survive_a_backup_and_a_restore() {
    let mut w = World::new();
    w.write("Saves/Two/a.txt", "upper");
    w.write("Saves/two/a.txt", "lower");
    w.backup = w.back_up(Sort::Own);
    w.then = picture(&w.top());
    fs::remove_dir_all(w.game().join("Saves/Two")).unwrap();
    // Both would land in the one that is left.
    let e = w.restore(&Quiet).unwrap_err();
    assert!(e.0.contains("two"), "{e}");
    fs::remove_dir_all(w.game().join("Saves/two")).unwrap();
    w.restore(&Quiet).unwrap();
    assert_eq!(picture(&w.top()), w.then);
}

fn folder(root: Root, path: &str) -> Place {
    Place { root, path: path.into(), kind: Kind::Folder }
}

fn work_folder(w: &World) -> PathBuf {
    let all = fs::read_dir(w.game()).unwrap().map(|e| e.unwrap().path());
    all.into_iter().find(|p| p.to_str().unwrap().contains(".machinecove-restore-")).unwrap()
}

#[test]
fn a_game_that_starts_while_saves_are_put_back_loses_nothing() {
    /// Starts the game at a step of putting back, and lets it write over a file that the restore had put there.
    struct Plays<'a> {
        w: &'a World,
        at: u32,
        now: Cell<u32>,
        fails: bool,
    }
    impl Watch for Plays<'_> {
        fn step(&self, step: Step) -> Result<()> {
            let saves = || fs::read_dir(self.w.game().join("Saves")).unwrap().count();
            if self.fails && step == Step::Swapping && self.w.game().join("Saves/same.sav").exists() && saves() > 6 {
                return Err(Error::new("a pretend failure"));
            }
            if step == Step::PuttingBack && self.now.replace(self.now.get() + 1) == self.at {
                *self.w.playing.borrow_mut() = Playing::Yes;
                self.w.write("Saves/changed.sav", "played meanwhile");
            }
            Ok(())
        }
    }
    for fails in [true, false] {
        let steps = for_every_step(|at| {
            let w = if fails { World::new() } else { swapped_until(14) };
            let plays = Plays { w: &w, at, now: Cell::new(0), fails };
            if fails {
                assert!(w.restore(&plays).is_err());
            } else {
                let _ = w.settle(&plays);
            }
            let when = format!("played at {at}, fails: {fails}");
            let has_played = plays.now.get() > at;
            let more: &[&str] = if has_played { &["played meanwhile"] } else { &[] };
            w.assert_nothing_is_lost(more, &when);
            *w.playing.borrow_mut() = Playing::No;
            // What was put back before the game wrote to it counts as played on.
            w.settle(&Quiet).unwrap();
            w.assert_nothing_is_lost(more, &when);
            assert!(!w.journal(), "{when}");
            has_played
        });
        assert!(steps > 15, "{steps}");
    }
}

#[test]
fn a_game_that_runs_before_anything_was_put_back_is_waited_for() {
    struct Starts<'a>(&'a World);
    impl Watch for Starts<'_> {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::PuttingBack {
                *self.0.playing.borrow_mut() = Playing::Yes;
            }
            Ok(())
        }
    }
    let w = swapped_until(14);
    let before = picture(&w.game().join("Saves"));
    assert!(matches!(w.settle(&Starts(&w)).unwrap(), Settled::Waiting(_)));
    assert_eq!(picture(&w.game().join("Saves")), before);
    *w.playing.borrow_mut() = Playing::No;
    assert!(matches!(w.settle(&Quiet).unwrap(), Settled::PutBack { .. }));
    w.assert_old_or_new("afterwards");
}

#[test]
fn an_empty_save_folder_elsewhere_does_not_stop_putting_back() {
    let mut w = World::with_places(vec![folder(Root::Proton, "users/a"), folder(Root::Game, "Saves")], false);
    let save = w.top().join("drive_c/users/a/x");
    fs::create_dir(w.game().join("Saves")).unwrap();
    write(&save, "then").unwrap();
    w.backup = w.back_up(Sort::Own);
    write(&save, "now").unwrap();
    let before = picture(&w.top());
    struct Fails(Cell<u32>);
    impl Watch for Fails {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping && self.0.replace(self.0.get() + 1) == 2 {
                return Err(Error::new("a pretend failure"));
            }
            Ok(())
        }
    }
    assert!(w.restore(&Fails(Cell::new(0))).is_err());
    assert_eq!(picture(&w.top()), before);
    assert_eq!(w.settle(&Quiet).unwrap(), Settled::Nothing);
}

/// The restore counts, but what was moved aside is still there, because the game was started.
fn not_cleaned_up() -> (World, PathBuf) {
    struct Starts<'a>(&'a World);
    impl Watch for Starts<'_> {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping {
                *self.0.playing.borrow_mut() = Playing::Yes;
            }
            Ok(())
        }
    }
    let w = World::new();
    let done = w.restore(&Starts(&w)).unwrap();
    assert!(!done.is_clean);
    *w.playing.borrow_mut() = Playing::No;
    (w, done.safety.unwrap())
}

#[test]
fn a_lost_safety_copy_is_made_again_from_what_was_moved_aside() {
    for text in [None, Some("damaged")] {
        let (w, safety) = not_cleaned_up();
        match text {
            None => fs::remove_file(&safety).unwrap(),
            Some(text) => fs::write(&safety, text).unwrap(),
        }
        let Settled::Finished { found } = w.settle(&Quiet).unwrap() else { panic!() };
        let _ = fs::remove_file(&safety);
        assert!(found.is_some() && !w.journal());
        w.assert_nothing_is_lost(&[], "afterwards");
        assert_eq!(picture(&w.top()), w.then);
    }
}

#[test]
fn a_restored_safety_copy_is_not_dropped_as_too_old() {
    let w = World::new();
    for n in 0..5 {
        w.restore(&Quiet).unwrap();
        w.write("Saves/changed.sav", &format!("played {n}"));
    }
    let all = w.spot.list(7).unwrap();
    let oldest = &all.iter().rfind(|b| b.sort == Sort::Safety).unwrap().file;
    w.with_job(|job| restore(job, oldest, &Quiet)).unwrap();
    assert!(oldest.exists());
}

#[test]
fn saves_that_cannot_be_put_back_yet_are_copied_only_once() {
    use std::os::unix::fs::PermissionsExt;
    let w = half_swapped();
    w.write("Saves/new.sav", "played");
    let may = |mode| fs::set_permissions(w.game().join("Saves"), fs::Permissions::from_mode(mode)).unwrap();
    may(0o555);
    for _ in 0..3 {
        assert!(w.settle(&Quiet).is_err());
    }
    let found = || w.spot.list(7).unwrap().iter().filter(|b| b.sort == Sort::Found).count();
    assert_eq!(found(), 1);
    may(0o755);
    let Settled::PutBack { found: Some(_) } = w.settle(&Quiet).unwrap() else { panic!("the user should hear of it") };
    assert_eq!(found(), 1);
    w.assert_old_or_new("afterwards");
    w.assert_nothing_is_lost(&["played"], "afterwards");
}

#[test]
fn a_game_installed_inside_its_proton_data_can_be_restored() {
    let ours = "Program Files/Ox";
    for places in [
        vec![folder(Root::Proton, ours), folder(Root::Game, "Saves")],
        vec![folder(Root::Proton, ours)],
        vec![folder(Root::Proton, "Program Files/Ox/Saves"), folder(Root::Game, "Saves")],
        vec![folder(Root::Proton, ours), folder(Root::Game, "")],
    ] {
        let mut w = World::with_places(places, true);
        w.write("Saves/x", "then");
        w.write("ox.exe", "program");
        w.backup = w.back_up(Sort::Own);
        w.then = picture(&w.top());
        w.write("Saves/x", "now");
        w.write("Saves/y", "now too");
        w.now = picture(&w.top());
        w.restore(&Quiet).unwrap();
        assert_eq!(picture(&w.top()), w.then, "{:?}", w.places);
        w.assert_nothing_is_lost(&[], "afterwards");
    }
}

#[test]
fn a_restore_that_can_never_be_finished_can_be_left_as_it_is() {
    // The game was deleted and installed again, before and after the restore counted.
    for w in [half_swapped(), not_cleaned_up().0] {
        fs::remove_dir_all(w.game()).unwrap();
        w.write("ox.exe", "program");
        w.write("Saves/new.sav", "played since");
        let there = picture(&w.top());
        let Settled::Waiting(why) = w.settle(&Quiet).unwrap() else { panic!() };
        assert!(why.contains("not in"), "{why}");
        let GivenUp::Kept(kept) = w.with_job(|job| give_up(job, None)).unwrap() else { panic!() };
        assert_eq!(picture(&w.top()), there, "nothing is touched");
        assert!(!w.journal());
        let listed = w.spot.list(7).unwrap();
        assert!(listed.iter().any(|b| b.file == kept[0] && b.sort == Sort::Own), "{listed:?}");
        w.assert_nothing_is_lost(&["played since"], "afterwards");
    }
    // Notes that cannot be read are no reason to be stuck either.
    let w = half_swapped();
    fs::write(w.dir.path().join("data/restores/7.json"), "{").unwrap();
    let there = picture(&w.top());
    let GivenUp::Kept(kept) = w.with_job(|job| give_up(job, None)).unwrap() else { panic!() };
    assert!(!w.journal() && picture(&w.top()) == there);
    for n in 0..6 {
        w.write("Saves/new.sav", &format!("played {n}"));
        w.restore(&Quiet).unwrap();
    }
    assert!(kept[0].exists(), "it is not dropped as an old copy");
    // One of a newer version does make sense, only not here.
    let w = half_swapped();
    fs::write(w.dir.path().join("data/restores/7.json"), r#"{"version": 99}"#).unwrap();
    assert!(w.with_job(|job| give_up(job, None)).is_err() && w.journal());
}

#[test]
fn a_safety_copy_on_a_card_with_another_path_is_found() {
    let mut w = World::new();
    let card = w.dir.path().join("media/card");
    fs::create_dir_all(&card).unwrap();
    w.spot = Spot::choose(&card).unwrap();
    w.backup = w.back_up(Sort::Own);
    fs::remove_file(w.game().join("Saves/same.sav")).unwrap();
    let before = picture(&w.top());
    struct Middle(Cell<u32>);
    impl Watch for Middle {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping && self.0.replace(self.0.get() + 1) == 7 {
                panic_any(Dead);
            }
            Ok(())
        }
    }
    hush();
    assert!(catch_unwind(AssertUnwindSafe(|| w.restore(&Middle(Cell::new(0))))).is_err());
    for file in fs::read_dir(work_folder(&w).join("out")).unwrap() {
        fs::remove_file(file.unwrap().path()).unwrap();
    }
    fs::rename(&card, w.dir.path().join("media/card1")).unwrap();
    let moved = w.spot.found_again(&w.dir.path().join("media")).unwrap();
    let own = Spot::own(&w.dir.path().join("data"));
    let done = w.with_job(|job| settle(&Job { spot: &own, own_spot: &own, spots: &[moved], ..*job }, &Quiet)).unwrap();
    assert!(matches!(done, Settled::PutBack { .. }), "{done:?}");
    assert_eq!(picture(&w.top()), before);
}

#[test]
fn what_a_game_writes_to_a_file_it_opened_before_it_was_moved_is_kept() {
    use std::io::Write;
    /// Starts the game at a step of putting back. It opens a save then, and writes to it when all is over.
    struct Opens<'a>(&'a World, u32, Cell<u32>, RefCell<Option<fs::File>>);
    impl Watch for Opens<'_> {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::PuttingBack && self.2.replace(self.2.get() + 1) == self.1 {
                *self.0.playing.borrow_mut() = Playing::Yes;
                let path = self.0.game().join("Saves/changed.sav");
                *self.3.borrow_mut() = fs::File::options().append(true).open(path).ok();
            }
            Ok(())
        }
    }
    for_every_step(|n| {
        let w = swapped_until(14);
        let opens = Opens(&w, n, Cell::new(0), RefCell::new(None));
        let _ = w.settle(&opens);
        if let Some(mut file) = opens.3.take() {
            file.write_all(b", played on").unwrap();
            let is_kept = || w.known().iter().any(|k| k.ends_with(", played on"));
            assert!(is_kept(), "opened at {n}");
            *w.playing.borrow_mut() = Playing::No;
            w.settle(&Quiet).unwrap();
            assert!(is_kept() && !w.journal(), "opened at {n}, afterwards");
        }
        opens.2.get() > n
    });
}

#[test]
fn deleted_files_that_come_back_after_a_power_cut_are_deleted_again() {
    let w = swapped_until(16);
    let gone = work_folder(&w).join("gone");
    struct Three<'a>(&'a Path);
    impl Watch for Three<'_> {
        fn step(&self, _: Step) -> Result<()> {
            let some = fs::read_dir(self.0).is_ok_and(|all| all.count() >= 3);
            if some { Err(Error::new("a pretend failure")) } else { Ok(()) }
        }
    }
    assert!(w.settle(&Three(&gone)).is_err());
    let inside = |f: PathBuf| (fs::read(&f).unwrap(), f);
    let old: Vec<(Vec<u8>, PathBuf)> = fs::read_dir(&gone).unwrap().map(|e| inside(e.unwrap().path())).collect();
    /// Stops dead once the old ones are deleted, while the list still names them.
    struct Dies<'a>(&'a Path, &'a Path);
    impl Watch for Dies<'_> {
        fn step(&self, _: Step) -> Result<()> {
            if fs::read_dir(self.0).unwrap().next().is_none() {
                let journal: serde_json::Value = serde_json::from_slice(&fs::read(self.1).unwrap()).unwrap();
                assert!(journal["gone"].as_array().unwrap().len() >= 3);
                panic_any(Dead);
            }
            Ok(())
        }
    }
    let journal = w.dir.path().join("data/restores/7.json");
    assert!(catch_unwind(AssertUnwindSafe(|| w.settle(&Dies(&gone, &journal)))).is_err());
    for (bytes, file) in old {
        fs::write(file, bytes).unwrap();
    }
    assert!(matches!(w.settle(&Quiet).unwrap(), Settled::PutBack { .. }));
    w.assert_old_or_new("afterwards");
}
