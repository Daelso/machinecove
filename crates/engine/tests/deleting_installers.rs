//! The only thing of the user's that is ever deleted: an installer, if the user turned that on. Whatever happens, the
//! game is complete, or every file of its installer is still there. If anything is unclear, the installer stays.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod world;

use machinecove_engine::installs::read::{Memory, read};
use machinecove_engine::installs::{Case, Decision, Done, Installs, Rest, Step, WORK_FOLDER, Watch};
use machinecove_engine::{Error, Result};
use machinecove_testkit::setup::{Built, FakeSetup};
use machinecove_testkit::write;
use serde_json::{Value, json};
use std::cell::{Cell, RefCell};
use std::fs::{self, File};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, SystemTime};
use world::*;

/// When the install in a record written by hand came to its end.
fn earlier() -> SystemTime {
    now() - Duration::from_secs(1000)
}

fn clearing() -> Value {
    json!({ "clearing": { "at": earlier() } })
}

fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

fn names(paths: &[PathBuf]) -> Vec<&str> {
    paths.iter().map(|path| path.file_name().unwrap().to_str().unwrap()).collect()
}

/// A world whose installers are to be deleted.
fn world() -> World {
    deleting(World::new())
}

fn deleting(w: World) -> World {
    w.delete_installers.set(true);
    w
}

fn dlc() -> FakeSetup {
    FakeSetup::gog("55", "More Of It").addon_of(GAME).part_size(4000).file("data/Maps/more.dat", &noise(9000))
}

/// The game, and a DLC in three slices.
fn world_with_dlc() -> World {
    deleting(World::with(&[built().clone(), dlc().in_slices(4000).build()]))
}

impl World {
    /// The game is installed, and every file of the installers is as it was. Gives the only reason for that.
    #[track_caller]
    fn assert_kept(&self, done: &Done, when: &str) -> String {
        assert!(done.deleted.is_empty(), "{when}: {done:?}");
        assert!(done.place.join("play.exe").exists() && !done.kept.is_empty(), "{when}: {done:?}");
        assert!(done.kept.iter().all(|(_, why)| *why == done.kept[0].1), "{when}: {done:?}");
        assert_eq!(self.finished().len(), 1, "{when}");
        done.kept[0].1.clone()
    }

    /// Installs, with something else going on at the first step that this is true for.
    fn install_while(&self, is_time: impl Fn(Step) -> bool, change: impl Fn()) -> Result<Done> {
        let was_done = Cell::new(false);
        let result = self.install(&Meanwhile(|step| {
            if !was_done.get() && is_time(step) {
                was_done.set(true);
                change();
            }
        }));
        assert!(was_done.get());
        result
    }

    fn rest(&self) -> Rest {
        let Case::InstallerLeft(rest) = self.settled() else { panic!("something is left") };
        rest
    }

    fn state(&self) -> Value {
        self.record()["state"].clone()
    }

    /// An install that was interrupted while its installer was deleted. The game is complete.
    fn interrupted() -> Self {
        let w = Self::new();
        w.put_record(ID, 1, clearing());
        put(&w.place(), &complete());
        w
    }
}

// ---- nothing in the way

#[test]
fn the_installer_is_deleted_and_nothing_else() {
    let mut w = world();
    let done = w.install(&Quiet).unwrap();
    assert_eq!(names(&done.deleted), ["setup0-1.bin", "setup0-2.bin", "setup0.exe"]);
    assert_eq!((done.kept, done.exe), (vec![], Some(w.place().join("play.exe"))));
    assert_eq!(w.forget_deleted(), 3);
    assert!(w.has_all_or_nothing(NAME, "afterwards"), "and the folder of the installer is still there");
    assert_eq!((w.finished(), w.settle()), (vec![(w.place(), now())], vec![]));
    assert_eq!(w.state(), json!({ "finished": { "at": now() } }));
}

#[test]
fn an_installer_stays_as_long_as_nobody_wants_it_deleted() {
    let w = World::new();
    let watch = Meanwhile(|step| assert!(!matches!(step, Step::Reading { .. }), "there is no need for that"));
    let done = w.install(&watch).unwrap();
    assert_eq!((done.deleted, done.kept), (vec![], vec![]));
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
}

/// Parts first and the `.exe` last. The game counts before the first one goes.
#[test]
fn the_exe_goes_last_and_only_once_the_game_counts() {
    let w = world_with_dlc();
    let all = w.installers();
    let seen = RefCell::new(Vec::new());
    let watch = Meanwhile(|_| {
        let left: Vec<PathBuf> = all.iter().filter(|path| path.exists()).cloned().collect();
        if left.len() < all.len() {
            assert_eq!(w.finished(), [(w.place(), now())]);
            assert_eq!(w.state(), json!({ "clearing": { "at": now() } }));
            assert!(w.place().join("play.exe").exists());
        }
        if seen.borrow().last() != Some(&left) {
            seen.borrow_mut().push(left);
        }
    });
    let done = w.install(&watch).unwrap();
    let order = ["setup0-1.bin", "setup0-2.bin", "setup1-1.bin", "setup1-2.bin", "setup1-3.bin"];
    assert_eq!(names(&done.deleted), [&order[..], &["setup1.exe", "setup0.exe"]].concat());
    // One at a time, and each after a step of its own.
    let counts: Vec<usize> = seen.borrow().iter().map(Vec::len).collect();
    assert_eq!(counts, [7, 6, 5, 4, 3, 2, 1, 0]);
}

/// The games folder itself, a folder in it, another games folder, and another drive.
#[test]
fn it_does_not_matter_where_the_installers_lie() {
    let elsewhere = tempfile::tempdir().unwrap();
    let (game, more) = (built(), dlc().in_slices(4000).build());
    for where_to in ["games", "games/Some Folder", "more"] {
        let mut w = deleting(World::with(&[]));
        let above = w.dir.path().join("all").join(where_to);
        let (exe, dlc) = (game.write(&above, "setup").unwrap(), more.write(elsewhere.path(), "dlc").unwrap());
        let read = |exe: &Path| read(exe, Duration::ZERO, &Memory::default()).unwrap();
        w.setups = vec![read(&exe), read(&dlc)];
        let place = w.outlook().unwrap().place;
        let done = w.install(&Quiet).unwrap();
        assert_eq!((done.deleted.len(), done.kept.len(), &done.place), (7, 0, &place), "{where_to}");
        assert!(w.installers().iter().all(|path| !path.exists()), "{where_to}");
        assert!(above.is_dir() && elsewhere.path().is_dir(), "no folder goes, even if it is empty");
        // Everything that was there before the installers.
        assert!(w.added("afterwards").keys().all(|path| path.contains(TITLE) || path == "games/Some Folder"));
    }
}

/// People keep games on another drive and lead there with a link. The files are the very ones that were opened.
#[test]
fn a_folder_behind_a_link_is_fine() {
    let mut w = world();
    let link = w.dir.path().join("link");
    symlink(w.games().join(TITLE), &link).unwrap();
    let there = w.setups[0].exe.clone();
    w.setups = vec![read(&link.join("setup0.exe"), Duration::ZERO, &Memory::default()).unwrap()];
    let done = w.install(&Quiet).unwrap();
    assert_eq!((done.deleted.len(), done.kept.len()), (3, 0));
    assert!(!there.exists() && link.is_symlink() && link.is_dir());
}

/// What has another name as well is not lost.
#[test]
fn another_name_of_the_same_file_is_not_touched() {
    let mut w = world();
    let others: Vec<PathBuf> = w.installers().iter().map(|path| path.with_extension("kept")).collect();
    for (path, other) in w.installers().iter().zip(&others) {
        fs::hard_link(path, other).unwrap();
    }
    w.before = picture(&w.dir.path().join("all"));
    assert_eq!(w.install(&Quiet).unwrap().deleted, [1, 2, 0].map(|at| w.installers()[at].clone()));
    assert_eq!(w.forget_deleted(), 3);
    assert!(w.has_all_or_nothing(NAME, "every other name has its contents"));
    assert!(others.iter().all(|path| path.metadata().unwrap().nlink() == 1));
}

// ---- several installers with the same files

#[test]
fn a_file_that_two_installers_name_is_deleted_once() {
    let mut w = world_with_dlc();
    let link = w.dir.path().join("link");
    symlink(w.games().join(TITLE), &link).unwrap();
    // The same DLC, twice by its name and once through a link.
    let again = read(&link.join("setup1.exe"), Duration::ZERO, &Memory::default()).unwrap();
    w.setups.extend([w.setups[1].clone(), again]);
    let done = w.install(&Quiet).unwrap();
    assert_eq!((done.deleted.len(), done.kept), (7, vec![]));
    assert_eq!(w.forget_deleted(), 7);
    assert_eq!((w.state(), w.settle()), (json!({ "finished": { "at": now() } }), vec![]));
}

/// An installer may read parts under the name that it was built with. Then nobody knows whose they are: it could name
/// those of any other installer in the folder.
#[test]
fn parts_with_another_name_than_the_installer_may_belong_to_another_one() {
    // The second one's parts begin like those of an installer called "setup", but they belong to "setup-1".
    for (built_as, name) in [("parts", "renamed"), ("setup-1", "setup"), ("setup", "setup-1")] {
        let mut w = deleting(World::with(&[]));
        let folder = w.games().join("Several");
        let exe = game().built_as(built_as).in_slices(8000).build().write(&folder, built_as).unwrap();
        let renamed = folder.join(format!("{name}.exe"));
        fs::rename(exe, &renamed).unwrap();
        w.setups = vec![read(&renamed, Duration::ZERO, &Memory::default()).unwrap()];
        assert_eq!(names(&w.setups[0].slices), [1, 2].map(|number| format!("{built_as}-{number}.bin")));
        w.before = picture(&w.dir.path().join("all"));
        let done = w.install(&Quiet).unwrap();
        let why = w.assert_kept(&done, name);
        assert_eq!(why, format!("\"{built_as}-1.bin\" may belong to another installer"));
        assert_eq!((done.kept.len(), w.forget_deleted()), (3, 0));
    }
}

// ---- reading back

#[test]
fn every_file_is_read_back_before_the_game_gets_its_name() {
    let w = world();
    let bytes = complete().values().flatten().map(|contents| contents.len() as u64).sum::<u64>();
    let seen = Cell::new(None);
    let watch = Meanwhile(|step| {
        if let Step::Reading { done, all } = step {
            assert!(all == bytes && done >= seen.get().unwrap_or(0) && !w.place().exists());
            seen.set(Some(done));
        }
    });
    w.install(&watch).unwrap();
    assert_eq!(seen.get(), Some(bytes));
}

/// The size is right, so nothing else would notice it.
#[test]
fn a_bad_byte_on_the_drive_leaves_nothing_and_the_installer_stays() {
    for (bad, contents) in complete() {
        let Some(contents) = contents.filter(|contents| !contents.is_empty()) else { continue };
        for at in [0, contents.len() - 1] {
            let w = world();
            let change = || {
                let id = w.record()["id"].as_str().unwrap().to_string();
                let mut contents = contents.clone();
                contents[at] ^= 1;
                fs::write(w.games().join(format!("{WORK_FOLDER}{id}")).join(&bad), contents).unwrap();
            };
            let failure = w.install_while(|step| matches!(step, Step::Reading { .. }), change).unwrap_err().to_string();
            let why = format!("The drive did not keep \"{bad}\" as it was written. Nothing was installed.");
            assert_eq!(failure, why);
            w.assert_untouched();
        }
    }
}

#[test]
fn cancel_works_while_the_game_is_read_back() {
    struct Cancel;
    impl Watch for Cancel {
        fn step(&self, step: Step) -> Result<()> {
            assert!(step.can_stop() || step == Step::CleaningUp, "{step:?}");
            let is_far = matches!(step, Step::Reading { done, all } if done > all / 2);
            if is_far { Err(Error::new("Cancelled")) } else { Ok(()) }
        }
    }
    let w = world();
    assert_eq!(w.install(&Cancel).unwrap_err().to_string(), "Cancelled. Nothing was installed.");
    w.assert_untouched();
}

// ---- when the installer stays

#[test]
fn the_installer_stays_if_no_program_was_found() {
    let setup = FakeSetup::gog(GAME, TITLE).info("").file("data/a", b"a").in_slices(4000).build();
    let w = deleting(World::with(&[setup]));
    let done = w.install(&Quiet).unwrap();
    assert_eq!((done.exe, &done.deleted), (None, &vec![]));
    assert_eq!(done.kept.iter().map(|(path, _)| path.clone()).collect::<Vec<_>>(), w.installers());
    let why = "The program of the game was not found, so the installer may still be needed";
    assert!(done.kept.iter().all(|(_, said)| said == why), "{:?}", done.kept);
    w.added("the installer is as it was");
    assert_eq!(w.state(), json!({ "finished": { "at": now() } }));
}

/// Something changes one of the files, at any moment after the game was unpacked.
#[test]
fn if_one_file_changes_none_is_deleted() {
    type Change = fn(&Path);
    let changes: [(Change, &str); 6] = [
        (|path| fs::write(path, "other contents").unwrap(), "is no longer the file that the game was installed from"),
        (
            |path| {
                let file = File::options().write(true).open(path).unwrap();
                file.set_modified(now()).unwrap();
            },
            "is no longer the file that the game was installed from",
        ),
        (
            // A copy that looks the same.
            |path| {
                let time = path.metadata().unwrap().modified().unwrap();
                let copy = path.with_extension("copy");
                fs::copy(path, &copy).unwrap();
                File::options().write(true).open(&copy).unwrap().set_modified(time).unwrap();
                fs::rename(copy, path).unwrap();
            },
            "is no longer the file that the game was installed from",
        ),
        (
            // A link to the very file.
            |path| {
                let moved = path.with_extension("moved");
                fs::rename(path, &moved).unwrap();
                symlink(moved, path).unwrap();
            },
            "is not an ordinary file",
        ),
        (
            |path| {
                fs::rename(path, path.with_extension("moved")).unwrap();
                fs::create_dir(path).unwrap();
            },
            "is not an ordinary file",
        ),
        (|path| fs::rename(path, path.with_extension("moved")).unwrap(), "is no longer there"),
    ];
    let count = world_with_dlc().installers().len();
    let places = AtomicU32::new(0);
    for (change, why) in changes {
        for changed in 0..count {
            for_every_step(|n| {
                let mut w = world_with_dlc();
                let all = w.installers();
                let path = &all[changed];
                let (steps, there_then) = (Cell::new(0), Cell::new(None));
                let result = w.install(&Meanwhile(|step| {
                    let is_late = matches!(step, Step::Reading { .. } | Step::Placing | Step::CleaningUp);
                    if is_late && steps.replace(steps.get() + 1) == n {
                        there_then.set(Some(all.iter().filter(|path| path.exists()).count()));
                        if path.exists() {
                            change(path);
                        }
                    }
                }));
                let Some(there_then) = there_then.get() else { return false };
                let done = result.unwrap();
                let when = format!("{why}: {path:?} at {n}, {done:?}");
                if there_then == count && steps.get() > n + 1 {
                    let name = path.file_name().unwrap().to_str().unwrap();
                    assert_eq!(w.assert_kept(&done, &when), format!("\"{name}\" {why}"));
                    for other in all.iter().filter(|other| *other != path) {
                        assert!(other.exists(), "{when}");
                    }
                    assert_eq!(w.state(), json!({ "finished": { "at": now() } }), "{when}: nothing is left to ask");
                    places.fetch_add(1, Ordering::SeqCst);
                }
                // What has this name now is not what was opened, so it stays in any case. A name that is gone stays so.
                assert!(why.ends_with("there") || !done.deleted.contains(path) || !path.exists(), "{when}");
                let left = done.kept.iter().map(|(path, _)| path);
                assert!(left.clone().all(|path| path.symlink_metadata().is_ok()), "{when}");
                assert!(done.deleted.iter().all(|path| path.symlink_metadata().is_err()), "{when}");
                w.forget_deleted();
                true
            });
        }
    }
    println!("{} changes before the first removal", places.load(Ordering::SeqCst));
}

/// Something changes between two removals. The next one is not deleted any more.
#[test]
fn each_file_is_looked_at_again_before_it_goes() {
    let w = world_with_dlc();
    let all = w.installers();
    let is_time = |_| all.iter().any(|path| !path.exists());
    // The second one to go.
    let changed = &all[2];
    let done = w.install_while(is_time, || fs::write(changed, "other contents").unwrap()).unwrap();
    assert_eq!(names(&done.deleted), ["setup0-1.bin"]);
    assert_eq!((done.kept.len(), fs::read(changed).unwrap()), (6, b"other contents".to_vec()));
    assert!(done.kept.iter().all(|(_, why)| why.starts_with("\"setup0-2.bin\" is no longer the file")));
    assert_eq!(w.finished(), [(w.place(), now())]);
    let why = w.rest().why_not.unwrap();
    assert_eq!(why, "\"setup0-2.bin\" is no longer the file that the game was installed from");
    assert_eq!(w.decide_about_installer(Decision::DeleteInstaller).unwrap_err().to_string(), why);
    assert_eq!(all.iter().filter(|path| path.exists()).count(), 6);
}

#[test]
fn the_installer_stays_if_the_game_was_changed_meanwhile() {
    let w = world();
    let change = || fs::remove_file(w.place().join("data/Maps/small.dat")).unwrap();
    let done = w.install_while(|_| w.place().exists(), change).unwrap();
    assert!(done.deleted.is_empty());
    assert!(done.kept.iter().all(|(_, why)| why == "Files of the game are missing or changed"), "{done:?}");
    assert!(w.installers().iter().all(|path| path.exists()));
}

/// One of two folders may not be changed. That is known before anything goes.
#[test]
fn if_one_folder_may_not_be_changed_all_installers_stay() {
    let mut w = world_with_dlc();
    let folder = w.games().join("Locked");
    let exe = dlc().in_slices(4000).build().write(&folder, "dlc").unwrap();
    w.setups[1] = read(&exe, Duration::ZERO, &Memory::default()).unwrap();
    w.before = picture(&w.dir.path().join("all"));
    set_mode(&folder, 0o555);
    let done = w.install(&Quiet).unwrap();
    set_mode(&folder, 0o755);
    let why = w.assert_kept(&done, "locked");
    assert!(why.contains("Locked") && why.ends_with("it may not be read or changed"), "{why}");
    assert_eq!((done.kept.len(), w.forget_deleted()), (7, 0));
}

#[test]
fn a_removal_that_fails_half_way_leaves_the_game_and_names_the_rest() {
    let mut w = world();
    let folder = w.games().join(TITLE);
    let all = w.installers();
    let done = w.install_while(|_| !all[1].exists(), || set_mode(&folder, 0o555)).unwrap();
    assert_eq!(names(&done.deleted), ["setup0-1.bin"]);
    let why = "\"setup0-2.bin\" could not be deleted: it may not be read or changed".to_string();
    assert_eq!(done.kept, [(all[0].clone(), why.clone()), (all[2].clone(), why)]);
    assert_eq!(w.forget_deleted(), 1);
    assert!(w.has_all_or_nothing(NAME, "afterwards"));
    assert_eq!(w.finished(), [(w.place(), now())]);

    // The user can still have it deleted. It fails for the same reason first, and nothing is lost by that.
    let failure = w.decide_about_installer(Decision::DeleteInstaller).unwrap_err().to_string();
    assert!(failure.contains("it may not be read or changed"), "{failure}");
    assert_eq!(names(&w.rest().files), ["setup0-2.bin", "setup0.exe"]);
    set_mode(&folder, 0o755);
    w.decide_about_installer(Decision::DeleteInstaller).unwrap();
    assert_eq!((w.forget_deleted(), w.settle()), (2, vec![]));
    assert!(w.has_all_or_nothing(NAME, "decided"));
}

// ---- the proof

impl World {
    /// For the only install, whatever its ID is.
    fn decide_about_installer(&self, decision: Decision) -> Result<()> {
        let id = self.record()["id"].as_str().unwrap().to_string();
        self.with_installs(|installs| installs.decide(&id, decision, &Quiet))
    }

    /// A complete game, or every file of the installer. Gives whether the game is there and how many files are gone.
    #[track_caller]
    fn is_safe(&mut self, when: &str) -> (bool, usize) {
        let gone = self.forget_deleted();
        let is_there = self.has_all_or_nothing(NAME, when);
        assert!(is_there || gone == 0, "{when}: no game, and {gone} files of the installer are gone");
        assert_eq!(self.finished().len(), usize::from(is_there), "{when}");
        (is_there, gone)
    }

    /// Settling as often as one likes deletes nothing of an installer. The user decides, and then it is over.
    #[track_caller]
    fn settle_and_decide(&mut self, when: &str) -> bool {
        let there: Vec<PathBuf> = self.installers().into_iter().filter(|path| path.exists()).collect();
        self.settle();
        let left = self.settle();
        assert!(there.iter().all(|path| path.exists()), "{when}: something went by itself");
        let (is_there, gone) = self.is_safe(when);
        for left in left {
            let Case::InstallerLeft(rest) = &left.what else {
                assert!(left.what == Case::Missing && !is_there, "{when}: {left:?}");
                continue;
            };
            assert_eq!((&rest.why_not, rest.files.len()), (&None, there.len()), "{when}");
            self.with_installs(|i| i.decide(&left.id, Decision::DeleteInstaller, &Quiet)).unwrap();
            assert_eq!(gone + self.forget_deleted(), self.installers().len(), "{when}");
            assert!(self.has_all_or_nothing(NAME, when) && self.settle().is_empty(), "{when}");
        }
        is_there
    }
}

#[test]
fn stopping_at_any_step_leaves_the_installer_or_a_complete_game() {
    hush();
    for how in [How::Fail, How::StopDead] {
        let (complete, half) = (AtomicU32::new(0), AtomicU32::new(0));
        let steps = for_every_step(|n| {
            let (mut w, stop) = (world(), Stop::new(n, how));
            let when = format!("{how:?} at {n}");
            let result = stop.run(|watch| w.install(watch));
            // As it was left, before anything looks after it.
            let gone = w.installers().iter().filter(|path| !path.exists()).count();
            assert!(gone == 0 || w.finished().len() == 1, "{when}: deleted before the game counts");
            if let Some(Ok(done)) = &result {
                assert_eq!((done.deleted.len(), done.kept.len()), (gone, 3 - gone), "{when}");
                assert!(done.kept.iter().all(|(_, why)| why == "a pretend failure"), "{when}: {done:?}");
            }
            let is_there = w.settle_and_decide(&when);
            assert!(is_there || !matches!(result, Some(Ok(_))), "{when}: it says that it is done");
            complete.fetch_add(u32::from(is_there && stop.was_reached()), Ordering::SeqCst);
            half.fetch_add(u32::from((1..3).contains(&gone)), Ordering::SeqCst);
            // Whatever is left, the game can be installed now.
            if !is_there {
                w.install(&Quiet).unwrap_or_else(|e| panic!("{when}: {e}"));
                assert_eq!(w.is_safe(&when), (true, 3), "{when}");
            }
            stop.was_reached()
        });
        let (complete, half) = (complete.into_inner(), half.into_inner());
        println!("{how:?}: {steps} places, {complete} with the game there, {half} with half an installer");
        assert!(steps > 35 && complete >= 8 && half == 2, "{how:?}");
    }
}

#[test]
fn stopping_again_while_settling_is_no_worse() {
    hush();
    let places = AtomicU32::new(0);
    for how in [How::Fail, How::StopDead] {
        for_every_step(|n| {
            let mut m = 0;
            loop {
                let (mut w, first, second) = (world(), Stop::new(n, How::StopDead), Stop::new(m, how));
                first.run(|watch| w.install(watch));
                let before = w.installers().iter().filter(|path| path.exists()).count();
                let _ = second.run(|watch| w.settle_with(watch));
                let when = format!("dead at {n}, then {how:?} at {m}");
                assert_eq!(w.installers().iter().filter(|path| path.exists()).count(), before, "{when}");
                w.settle_and_decide(&when);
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

/// The first failure is cleared up at once, and that may be stopped too.
#[test]
fn stopping_while_a_failure_is_cleared_up_is_no_worse() {
    hush();
    let places = AtomicU32::new(0);
    for how in [How::Fail, How::StopDead] {
        for_every_step(|n| {
            let mut m = n + 1;
            loop {
                let mut w = world();
                let twice = Twice(Stop::new(n, How::Fail), Stop::new(m, how));
                let when = format!("failed at {n}, then {how:?} at {m}");
                let _ = unless_dead(|| w.install(&twice));
                w.settle_and_decide(&when);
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

/// A game and two DLC. All three bring one file that is the same, and the second DLC is all in its `.exe`.
fn with_two_dlc(delete_installers: bool) -> World {
    static BUILT: OnceLock<[Built; 3]> = OnceLock::new();
    let all = BUILT.get_or_init(|| {
        let second = FakeSetup::gog("56", "Even More Of It").addon_of(GAME).part_size(4000);
        let second = second.file("DATA/Maps/small.dat", b"small").file("more/end.dat", &noise(5000));
        let first = dlc().file("data/maps/small.dat", b"small");
        [built().clone(), first.in_slices(8000).build(), second.build()]
    });
    let w = World::with(all);
    w.delete_installers.set(delete_installers);
    w
}

/// Every file and folder of the game with both DLC, as an install that nothing disturbs leaves it.
fn with_all_of_it() -> &'static Picture {
    static ALL: OnceLock<Picture> = OnceLock::new();
    ALL.get_or_init(|| {
        let w = with_two_dlc(false);
        let there = picture(&w.install(&Quiet).unwrap().place);
        assert!(complete().iter().all(|(path, contents)| there.get(path) == Some(contents)));
        let more = [("data/Maps/more.dat", noise(9000)), ("more/end.dat", noise(5000))];
        assert!(more.iter().all(|(path, contents)| there[*path].as_ref() == Some(contents)));
        let notes = ["goggame-55.info", "goggame-56.info"];
        assert!(notes.iter().all(|path| there.contains_key(*path)));
        // With the folder "more".
        assert_eq!(there.len(), complete().len() + 2 + 1 + 2, "{:?}", there.keys());
        there
    })
}

impl World {
    /// The game with both DLC, or nothing and every file of the installers as it was. Gives whether the game is there.
    #[track_caller]
    fn has_all_of_it_or_nothing(&mut self, when: &str) -> bool {
        let gone = self.forget_deleted();
        // Compares everything that was there before, the installers too.
        let added = self.added(when);
        let top = format!("games/{NAME}");
        let below = |(path, contents): (&String, &Option<Vec<u8>>)| (format!("{top}/{path}"), contents.clone());
        let expected: Picture = with_all_of_it().iter().map(below).chain([(top.clone(), None)]).collect();
        assert!(added.is_empty() || added == expected, "{when}: {:?}", added.keys());
        let is_there = !added.is_empty();
        assert!(gone == 0 || (is_there && self.delete_installers.get()), "{when}: {gone} files are gone");
        assert_eq!(self.finished().len(), usize::from(is_there), "{when}");
        is_there
    }
}

/// A game is never there without a DLC that was ticked.
#[test]
fn stopping_at_any_step_with_two_dlc_leaves_all_of_it_or_nothing() {
    hush();
    for (how, deletes) in [(How::Fail, false), (How::StopDead, false), (How::Fail, true), (How::StopDead, true)] {
        let (complete, half) = (AtomicU32::new(0), AtomicU32::new(0));
        let steps = for_every_step(|n| {
            let (mut w, stop) = (with_two_dlc(deletes), Stop::new(n, how));
            let when = format!("{how:?} at {n}, deleting: {deletes}");
            let result = stop.run(|watch| w.install(watch));
            // As it was left, before anything looks after it. A name means that all of it is there.
            let gone = w.installers().iter().filter(|path| !path.exists()).count();
            if w.place().exists() {
                assert!(picture(&w.place()) == *with_all_of_it(), "{when}: not all of it is there");
            }
            assert!(gone == 0 || w.finished().len() == 1, "{when}: deleted before the game counts");
            w.settle();
            let is_there = w.has_all_of_it_or_nothing(&when);
            assert!(is_there || !matches!(result, Some(Ok(_))), "{when}: it says that it is done");
            assert_eq!(gone, w.installers().iter().filter(|path| !path.exists()).count(), "{when}: gone by itself");
            complete.fetch_add(u32::from(is_there && stop.was_reached()), Ordering::SeqCst);
            half.fetch_add(u32::from((1..7).contains(&gone)), Ordering::SeqCst);
            // Whatever is left, it can be installed now.
            if !is_there {
                w.install(&Quiet).unwrap_or_else(|e| panic!("{when}: {e}"));
                assert!(w.has_all_of_it_or_nothing(&when), "{when}");
            }
            stop.was_reached()
        });
        let (complete, half) = (complete.into_inner(), half.into_inner());
        println!(
            "{how:?}, deleting: {deletes}: {steps} places, {complete} with the game there, {half} with half the installers"
        );
        assert!(steps > 40 && complete >= 2 && half == if deletes { 6 } else { 0 }, "{how:?}: {steps}, {half}");
    }
}

#[test]
fn stopping_again_while_settling_with_two_dlc_is_no_worse() {
    hush();
    let places = AtomicU32::new(0);
    for (how, deletes) in [(How::Fail, false), (How::StopDead, false), (How::Fail, true), (How::StopDead, true)] {
        for_every_step(|n| {
            let mut m = 0;
            loop {
                let (mut w, first, second) = (with_two_dlc(deletes), Stop::new(n, How::StopDead), Stop::new(m, how));
                first.run(|watch| w.install(watch));
                let _ = second.run(|watch| w.settle_with(watch));
                let when = format!("dead at {n}, then {how:?} at {m}, deleting: {deletes}");
                w.settle();
                w.has_all_of_it_or_nothing(&when);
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

/// Only what was ordered goes, although the other installer lies beside it.
#[test]
fn an_installer_of_a_dlc_that_was_not_ticked_stays() {
    let mut w = with_two_dlc(true);
    let left_out = w.setups.remove(2);
    let done = w.install(&Quiet).unwrap();
    assert_eq!((done.deleted.len(), done.kept), (6, vec![]));
    assert!(left_out.exe.exists() && !w.setups[1].exe.exists());
    assert_eq!(w.forget_deleted(), 6);
    let there = picture(&done.place);
    assert!(there.contains_key("data/Maps/more.dat") && !there.contains_key("more"));
}

/// What the user decided can be interrupted as well.
#[test]
fn stopping_while_the_rest_is_deleted_is_no_worse() {
    hush();
    for how in [How::Fail, How::StopDead] {
        for decision in [Decision::DeleteInstaller, Decision::KeepInstaller] {
            let steps = for_every_step(|n| {
                let (mut w, stop) = (World::interrupted(), Stop::new(n, how));
                let when = format!("{how:?} at {n}, {decision:?}");
                let result = stop.run(|watch| w.with_installs(|installs| installs.decide(ID, decision, watch)));
                let gone = w.installers().iter().filter(|path| !path.exists()).count();
                assert!(gone == 0 || decision == Decision::DeleteInstaller, "{when}");
                assert_eq!(matches!(result, Some(Ok(()))), !stop.was_reached(), "{when}");
                assert!(w.settle_and_decide(&when), "{when}");
                stop.was_reached()
            });
            println!("{how:?}, {decision:?}: {steps} places");
        }
    }
}

// ---- interrupted while deleting, each case built by hand

#[test]
fn nothing_more_is_deleted_by_itself() {
    // One after the other, in the order in which they go.
    for gone in 0..3 {
        let mut w = World::interrupted();
        let mut left: Vec<PathBuf> = w.installers().into_iter().rev().collect();
        for path in left.drain(..gone) {
            fs::remove_file(path).unwrap();
        }
        let bytes = left.iter().map(|path| path.metadata().unwrap().len()).sum();
        for _ in 0..3 {
            assert_eq!(w.rest(), Rest { files: left.clone(), bytes, why_not: None });
        }
        assert_eq!(w.forget_deleted(), gone);
        assert!(w.has_all_or_nothing(NAME, "settled"));
        assert_eq!(w.finished(), [(w.place(), earlier())], "it counts, since the time it had");
        assert!(gone > 0 || w.failure().contains("is installed already"));
        let place = w.with_installs(|installs| installs.look()).unwrap().remove(0).place;
        assert_eq!((place, w.state()), (w.place(), clearing()));
    }
}

#[test]
fn what_is_left_is_deleted_or_kept_as_the_user_decides() {
    for (decision, expected) in [(Decision::DeleteInstaller, 3), (Decision::KeepInstaller, 1)] {
        let mut w = World::interrupted();
        fs::remove_file(&w.installers()[1]).unwrap();
        w.decide(decision).unwrap();
        assert_eq!(w.forget_deleted(), expected, "{decision:?}");
        assert!(w.has_all_or_nothing(NAME, "decided"));
        assert_eq!((w.finished(), w.settle()), (vec![(w.place(), earlier())], vec![]));
        assert_eq!(w.state(), json!({ "finished": { "at": earlier() } }));
        for decision in [Decision::DeleteInstaller, Decision::KeepInstaller] {
            assert!(w.decide(decision).is_err(), "it is decided");
        }
        assert_eq!(w.forget_deleted(), 0);
    }
}

/// The user removed the rest by hand, or only the last note was missing.
#[test]
fn an_installer_that_is_gone_needs_no_decision() {
    for decision in [None, Some(Decision::DeleteInstaller), Some(Decision::KeepInstaller)] {
        let mut w = World::interrupted();
        for path in w.installers() {
            fs::remove_file(path).unwrap();
        }
        match decision {
            // It was gone after the page was shown.
            Some(decision) => w.decide(decision).unwrap(),
            None => assert_eq!(w.settled(), Case::InstallerGone),
        }
        assert_eq!((w.finished(), w.settle()), (vec![(w.place(), earlier())], vec![]));
        assert_eq!((w.state(), w.forget_deleted()), (json!({ "finished": { "at": earlier() } }), 3));
        assert!(w.has_all_or_nothing(NAME, "settled"));
    }
}

/// Its drive may be missing, so the question stays.
#[test]
fn an_installer_whose_folder_is_missing_is_not_taken_for_deleted() {
    let w = World::interrupted();
    let (folder, away) = (w.games().join(TITLE), w.dir.path().join("away"));
    fs::rename(&folder, &away).unwrap();
    assert_eq!((w.settled(), w.settled()), (Case::Missing, Case::Missing));
    assert_eq!((w.state(), w.finished().len()), (clearing(), 1));
    assert!(w.decide(Decision::DeleteInstaller).is_err());
    fs::rename(&away, &folder).unwrap();
    assert_eq!(w.rest().files.len(), 3);
}

/// Without the game, the installer is all there is.
#[test]
fn nothing_is_deleted_unless_the_game_is_complete() {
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
        let mut w = World::interrupted();
        harm(&w.place());
        let rest = w.rest();
        assert_eq!(rest.why_not.as_deref(), Some("Files of the game are missing or changed"));
        assert_eq!(rest.files.len(), 3);
        assert!(w.decide(Decision::DeleteInstaller).is_err());
        assert_eq!((w.forget_deleted(), w.state()), (0, clearing()));
        w.added("nothing was touched");
        w.decide(Decision::KeepInstaller).unwrap();
        assert_eq!((w.forget_deleted(), w.settle()), (0, vec![]));
    }

    let mut w = World::interrupted();
    fs::remove_dir_all(w.place()).unwrap();
    for _ in 0..2 {
        assert_eq!(w.settled(), Case::Missing, "the drive may be missing");
    }
    assert!(w.decide(Decision::DeleteInstaller).is_err() && w.decide(Decision::KeepInstaller).is_err());
    assert_eq!((w.forget_deleted(), w.state(), w.finished()), (0, clearing(), vec![]));
    w.assert_nothing_new();
}

impl World {
    #[track_caller]
    fn assert_nothing_new(&self) {
        assert_eq!(self.added("nothing is new"), Picture::new());
    }
}

/// The unfinished copy became the game, so nobody knows what this one is.
#[test]
fn nothing_is_deleted_while_an_unfinished_copy_is_there_too() {
    for has_game in [true, false] {
        let mut w = World::interrupted();
        put(&w.work(), &complete());
        if !has_game {
            fs::remove_dir_all(w.place()).unwrap();
        }
        let there = w.added("before");
        assert!(matches!(w.settled(), Case::Trouble(_)));
        assert!(w.decide(Decision::DeleteInstaller).is_err() && w.decide(Decision::RemoveCopy).is_err());
        assert_eq!((w.added("settled"), w.state(), w.forget_deleted()), (there, clearing(), 0));
    }
}

/// Only what is certainly the same as before the interruption. One doubt is enough for all of them.
#[test]
fn what_is_left_has_to_be_what_was_recorded() {
    type Change = fn(&Path);
    let changes: [(Change, &str); 4] = [
        (|path| fs::write(path, "other contents").unwrap(), "is no longer the file"),
        (|path| File::options().write(true).open(path).unwrap().set_modified(now()).unwrap(), "is no longer the file"),
        (
            |path| {
                fs::rename(path, path.with_extension("moved")).unwrap();
                symlink(path.with_extension("moved"), path).unwrap();
            },
            "is not an ordinary file",
        ),
        (
            |path| {
                fs::remove_file(path).unwrap();
                fs::create_dir(path).unwrap();
            },
            "is not an ordinary file",
        ),
    ];
    for (change, why) in changes {
        for changed in 0..3 {
            let w = World::interrupted();
            let path = &w.installers()[changed];
            change(path);
            let there = picture(&w.dir.path().join("all"));
            let rest = w.rest();
            assert_eq!(rest.files.len(), 3, "it is named all the same");
            assert!(rest.why_not.as_ref().is_some_and(|said| said.contains(why)), "{rest:?}");
            assert_eq!(w.decide(Decision::DeleteInstaller).unwrap_err().to_string(), rest.why_not.unwrap());
            assert!(picture(&w.dir.path().join("all")) == there, "{path:?} {why}");
            w.decide(Decision::KeepInstaller).unwrap();
            assert!(picture(&w.dir.path().join("all")) == there && w.settle().is_empty());
        }
    }
}

/// It changes only after the user decided.
#[test]
fn what_is_left_is_looked_at_again_before_each_removal() {
    for changed in 0..3 {
        let steps = for_every_step(|n| {
            let mut w = World::interrupted();
            let path = w.installers()[changed].clone();
            let now = Cell::new(0);
            let was_changed = Cell::new(false);
            let watch = Meanwhile(|_| {
                if now.replace(now.get() + 1) == n && path.exists() {
                    fs::write(&path, "other contents").unwrap();
                    was_changed.set(true);
                }
            });
            let result = w.with_installs(|installs| installs.decide(ID, Decision::DeleteInstaller, &watch));
            assert_eq!(result.is_err(), was_changed.get());
            assert_eq!(path.exists(), was_changed.get(), "at {n}");
            if n == 0 {
                assert_eq!(w.forget_deleted(), 0, "none if one differs");
                assert_eq!(w.rest().files.len(), 3);
            }
            now.get() > n
        });
        assert!(steps >= 4, "{steps}");
    }
}

#[test]
fn deleting_the_rest_needs_the_lock() {
    let mut w = World::interrupted();
    let lock = File::create(w.data().join("installs.lock")).unwrap();
    lock.try_lock().unwrap();
    for decision in [Decision::DeleteInstaller, Decision::KeepInstaller] {
        assert!(w.decide(decision).unwrap_err().to_string().contains("in another window"));
    }
    assert_eq!((w.forget_deleted(), w.state()), (0, clearing()));
}

/// The other decisions are not for this, and these are for nothing else.
#[test]
fn an_installer_is_only_deleted_where_that_was_going_on() {
    let mut w = World::interrupted();
    assert!(w.decide(Decision::KeepFolder).is_err() && w.decide(Decision::RemoveCopy).is_err());
    assert_eq!(w.state(), clearing());
    for state in [json!("working"), json!("placing"), json!("decided"), json!({ "finished": { "at": now() } })] {
        for (has_work, has_place) in [(true, true), (true, false), (false, true), (false, false)] {
            let mut w = World::new();
            w.put_record(ID, 1, state.clone());
            for (folder, is_there) in [(w.work(), has_work), (w.place(), has_place)] {
                if is_there {
                    put(&folder, &complete());
                }
            }
            for decision in [Decision::DeleteInstaller, Decision::KeepInstaller] {
                assert!(w.decide(decision).is_err(), "{state}");
            }
            w.settle();
            assert_eq!(w.forget_deleted(), 0, "{state}");
        }
    }
    assert_eq!(w.forget_deleted(), 0);
}

#[test]
fn a_damaged_record_deletes_nothing() {
    for (key, value) in [
        ("installers", json!([])),
        ("installers", json!([{ "path": "setup.exe", "size": 5, "time": now() }])),
        ("installers", json!([{ "path": "/tmp/.." , "size": 5, "time": now() }])),
        ("files", json!([])),
        ("state", json!("clearing")),
    ] {
        let mut w = World::interrupted();
        let mut record = w.record();
        record[key] = value;
        write(w.data().join(format!("installs/{ID}.json")), record.to_string()).unwrap();
        assert!(matches!(w.settled(), Case::Unreadable(_)), "{record}");
        assert!(w.decide(Decision::DeleteInstaller).is_err());
        assert_eq!(w.forget_deleted(), 0);
    }
}

/// The user removed the game by hand, copied the installer again, and installed it anew.
#[test]
fn an_older_question_about_the_same_folder_is_over() {
    let w = World::new();
    w.put_record(ID, 1, clearing());
    w.install(&Quiet).unwrap();
    assert_eq!((w.settle(), w.finished()), (vec![], vec![(w.place(), now())]));
    assert!(w.decide(Decision::DeleteInstaller).is_err());
    assert!(w.has_all_or_nothing(NAME, "the installer is there"));

    hush();
    for_every_step(|n| {
        let (w, stop) = (World::new(), Stop::new(n, How::StopDead));
        w.put_record(ID, 1, clearing());
        stop.run(|watch| w.install(watch));
        for _ in 0..2 {
            let all = w.settle();
            assert!(all.iter().all(|one| !matches!(one.what, Case::InstallerLeft(_))), "dead at {n}: {all:?}");
        }
        w.has_all_or_nothing(NAME, &format!("dead at {n}"));
        stop.was_reached()
    });
}

/// Paths from where the program was started mean something else after the next start.
#[test]
fn a_record_names_the_whole_path_of_an_installer() {
    let mut w = world();
    let up = "../".repeat(std::env::current_dir().unwrap().components().count() - 1);
    let relative = PathBuf::from(format!("{up}{}", w.setups[0].exe.display().to_string().trim_start_matches('/')));
    w.setups = vec![read(&relative, Duration::ZERO, &Memory::default()).unwrap()];
    let was_seen = Cell::new(false);
    w.install(&Meanwhile(|_| {
        if w.records().len() == 1 && w.state()["clearing"].is_object() {
            let record = w.record();
            let all = record["installers"].as_array().unwrap();
            assert!(all.iter().all(|one| one["path"].as_str().unwrap().starts_with('/')), "{all:?}");
            was_seen.set(true);
        }
    }))
    .unwrap();
    assert!(was_seen.get() && w.installers().iter().all(|path| !path.exists()));
}

#[test]
fn looking_changes_nothing() {
    let mut w = World::interrupted();
    let there = picture(w.dir.path());
    let look = |installs: &Installs| installs.look().unwrap().len();
    assert_eq!(w.with_installs(look), 1);
    assert!(picture(w.dir.path()) == there);
    assert_eq!(w.forget_deleted(), 0);
}
