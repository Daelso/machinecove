//! Everything the window does with saves goes through one front: what it finds, remembers and refuses.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::saves::{Kind, Place, Root};
use machinecove_engine::Result;
use machinecove_engine::control::Playing;
use machinecove_engine::saves::list;
use machinecove_engine::saves::restore::{GivenUp, Restored};
use machinecove_engine::saves::store::{Backup, Sort};
use machinecove_engine::saves::{
    Basis, Comparison, Doubt, ListState, Registry, Saves, Step, Subject, Survey, Trouble, Watch,
};
use machinecove_engine::steam::Steam;
use machinecove_engine::web::Download;
use machinecove_testkit::{FakePrefix, FakeSteam, write};
use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const ID: u32 = 7;

struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

struct World {
    dir: tempfile::TempDir,
    steam: Steam,
    prefix: FakePrefix,
    playing: Cell<Playing>,
    clock: Cell<u64>,
}

struct Page(&'static str);

impl Download for Page {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        let filler: String = (0..1200)
            .map(|i| format!("Filler {i}:\n  files:\n    \"<base>/filler\":\n      tags:\n        - save\n"))
            .collect();
        Ok(Some(format!("{filler}{}", self.0).into_bytes()))
    }
}

const OX: &str = r#"Ox:
  files:
    "<winAppData>/Ox/*.sav":
      tags: [save]
    "<base>/Saves":
      tags: [save]
  steam:
    id: 12
"#;

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Steam");
        FakeSteam::create(&root).unwrap();
        let prefix = FakePrefix::create(&root, ID).unwrap();
        write(dir.path().join("games/Ox/ox.exe"), "program").unwrap();
        let steam = Steam::open(&root).unwrap();
        fs::create_dir_all(dir.path().join("media")).unwrap();
        Self { dir, steam, prefix, playing: Cell::new(Playing::No), clock: Cell::new(1_798_718_400) }
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn game(&self) -> PathBuf {
        self.dir.path().join("games/Ox")
    }

    fn ox(&self) -> Subject {
        Subject { app_id: ID, title: "Ox".into(), place: self.game(), store: None, account: 22 }
    }

    fn save(&self, path: &str, text: &str) {
        write(self.prefix.drive.join(path), text).unwrap();
    }

    fn with<T>(&self, f: impl FnOnce(&Saves) -> T) -> T {
        self.clock.set(self.clock.get() + 60);
        f(&Saves {
            data: &self.data(),
            media: &self.dir.path().join("media"),
            steam: &self.steam,
            playing: &|_| self.playing.get(),
            free: &|_| Ok(u64::MAX),
            now: UNIX_EPOCH + Duration::from_secs(self.clock.get()),
        })
    }

    fn list(&self, page: &'static str) {
        self.with(|s| s.fetch_list(&Page(page))).unwrap();
    }

    fn survey(&self) -> Survey {
        self.with(|s| s.survey(&self.ox(), &[], &Quiet)).unwrap()
    }

    fn compare(&self, backup: &Backup) -> Comparison {
        self.with(|s| s.compare(&self.ox(), backup, &Quiet)).unwrap()
    }

    /// After a look at what is there now.
    fn restore(&self, backup: &Backup, places: &[Place], watch: &dyn Watch) -> std::result::Result<Restored, Trouble> {
        let seen = self.compare(backup);
        self.with(|s| s.restore(&self.ox(), backup, places, &seen, false, watch))
    }

    fn back_up(&self, places: &[Place]) -> std::result::Result<Backup, Trouble> {
        self.with(|s| s.back_up(&self.ox(), places, false, &Quiet))
    }
}

fn folder(path: &str) -> Place {
    Place { root: Root::Proton, path: path.into(), kind: Kind::Folder }
}

fn roaming(name: &str) -> String {
    format!("users/steamuser/AppData/Roaming/{name}")
}

fn why(trouble: Trouble) -> String {
    match trouble {
        Trouble::Other(e) => e.0,
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_game_on_the_list_is_sure_and_its_places_are_ticked() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    w.save(&roaming("Ox/settings.ini"), "s");
    w.save(&roaming("Other/b.txt"), "bb");
    w.list(OX);
    let survey = w.survey();
    assert_eq!(survey.basis, Basis::Listed("Ox".into()));
    let ticked: Vec<&str> = survey.found.iter().filter(|f| f.ticked).map(|f| f.place.path.as_str()).collect();
    assert_eq!(ticked, [roaming("Ox/*.sav")], "the empty one of the list is not shown");
    let others: Vec<&str> = survey.found.iter().filter(|f| !f.ticked).map(|f| f.place.path.as_str()).collect();
    assert_eq!(others, [roaming("Other"), roaming("Ox")]);
    assert_eq!((survey.found[0].files, survey.found[0].bytes), (1, 1));
    assert!(survey.found[0].newest.is_some());
}

#[test]
fn a_folder_that_adds_nothing_to_a_listed_place_is_not_shown_twice() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    w.list(OX);
    assert_eq!(w.survey().found.len(), 1);
}

#[test]
fn when_unsure_nothing_is_ticked_and_the_reason_is_known() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let doubt = |w: &World| {
        let survey = w.survey();
        assert!(survey.found.iter().all(|f| !f.ticked) && !survey.found.is_empty());
        let Basis::Unsure(doubt) = survey.basis else { panic!("{survey:?}") };
        doubt
    };
    assert_eq!(doubt(&w), Doubt::NoList);
    w.list("");
    assert_eq!(doubt(&w), Doubt::NotListed);
    w.list("OX!:\n  files:\n    \"<winAppData>/Ox\":\n      tags: [save]\nOx:\n  files:\n    \"<winAppData>/Ox\":\n      tags: [save]\n");
    assert_eq!(doubt(&w), Doubt::Several);
    w.list("Ox:\n  files:\n    \"<winAppData>/Elsewhere\":\n      tags: [save]\n");
    assert_eq!(doubt(&w), Doubt::NothingThere);
    fs::write(w.data().join("save-list.json"), "{").unwrap();
    assert_eq!(doubt(&w), Doubt::NoList);
    assert_eq!(w.with(|s| s.list_state()).unwrap(), ListState::Damaged);
}

#[test]
fn the_store_game_the_user_chose_decides() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    w.list(OX);
    let other = Subject { title: "Something else".into(), store: Some(12), ..w.ox() };
    let survey = w.with(|s| s.survey(&other, &[], &Quiet)).unwrap();
    assert_eq!(survey.basis, Basis::Listed("Ox".into()));
}

#[test]
fn saves_in_the_registry_are_not_kept_silent() {
    let w = World::new();
    let registry = "  registry:\n    HKEY_CURRENT_USER/Ox:\n      tags: [save]\n";
    assert_eq!(w.survey().registry, Registry::Nothing);
    w.list(Box::leak(format!("Ox:\n{registry}").into_boxed_str()));
    assert_eq!(w.survey().registry, Registry::Only);
    w.list(Box::leak(format!("{OX}{registry}").into_boxed_str()));
    assert_eq!(w.survey().registry, Registry::Too);
}

#[test]
fn what_was_backed_up_is_remembered_and_new_folders_are_pointed_out() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    w.save(&roaming("Other/b.txt"), "b");
    w.back_up(&[folder(&roaming("Other"))]).unwrap();
    w.save(&roaming("Later/c.txt"), "c");
    w.list(OX);
    let survey = w.survey();
    assert_eq!(survey.basis, Basis::Remembered);
    let shown: Vec<(&str, bool, bool)> =
        survey.found.iter().map(|f| (f.place.path.as_str(), f.ticked, f.is_new)).collect();
    let (other, later, ox) = (roaming("Other"), roaming("Later"), roaming("Ox/*.sav"));
    assert_eq!(shown, [(other.as_str(), true, false), (ox.as_str(), false, true), (later.as_str(), false, true)]);
}

#[test]
fn a_backup_needs_a_choice_that_holds_something() {
    let w = World::new();
    assert!(why(w.back_up(&[]).unwrap_err()).contains("Choose"));
    assert!(why(w.back_up(&[folder(&roaming("Nothing"))]).unwrap_err()).contains("no files"));
    let in_game = |path: &str| Place { root: Root::Game, path: path.into(), kind: Kind::Folder };
    w.save(&roaming("Ox/a.sav"), "a");
    let gone = Subject { place: "/nowhere".into(), ..w.ox() };
    let both = [folder(&roaming("Ox")), in_game("Saves")];
    let e = w.with(|s| s.back_up(&gone, &both, false, &Quiet)).unwrap_err();
    assert!(why(e).contains("not there"), "a part is never left out silently");
    assert!(w.with(|s| s.backups(ID)).unwrap().all.is_empty());
}

#[test]
fn nothing_happens_while_the_game_runs() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    for playing in [Playing::Yes, Playing::Unknown] {
        w.playing.set(playing);
        assert!(why(w.back_up(&places).unwrap_err()).contains("running"));
        assert!(w.restore(&backup, &places, &Quiet).is_err());
    }
    // It starts while the files are being copied.
    struct Starts<'a>(&'a World);
    impl Watch for Starts<'_> {
        fn step(&self, step: Step) -> Result<()> {
            if matches!(step, Step::Copying { .. }) {
                self.0.playing.set(Playing::Yes);
            }
            Ok(())
        }
    }
    w.playing.set(Playing::No);
    assert!(why(w.with(|s| s.back_up(&w.ox(), &places, false, &Starts(&w))).unwrap_err()).contains("running"));
    assert_eq!(w.with(|s| s.backups(ID)).unwrap().all.len(), 1);
}

#[test]
fn a_restore_needs_a_yes_to_exactly_these_places() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "then");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    w.save(&roaming("Ox/a.sav"), "now");
    let restore = |agreed: &[Place]| w.restore(&backup, agreed, &Quiet);
    assert!(restore(&[]).is_err() && restore(&[folder(&roaming("Other"))]).is_err());
    let done = restore(&places).unwrap();
    assert!(done.safety.is_some() && done.is_clean);
    assert_eq!(fs::read_to_string(w.prefix.drive.join(roaming("Ox/a.sav"))).unwrap(), "then");
}

#[test]
fn a_comparison_says_what_a_restore_would_change() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "then");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    let compare = || w.with(|s| s.compare(&w.ox(), &backup, &Quiet)).unwrap();
    let same = compare();
    assert!(!same.is_newer && same.unfamiliar.is_empty() && same.surplus.is_empty());
    assert_eq!((same.files, same.bytes), (1, 4));

    let file = fs::File::options().write(true).open(w.prefix.drive.join(roaming("Ox/a.sav"))).unwrap();
    file.set_modified(SystemTime::now() + Duration::from_secs(100)).unwrap();
    assert!(compare().is_newer);
    for _ in 0..5 {
        w.restore(&backup, &places, &Quiet).unwrap();
    }
    let oldest = w.with(|s| s.backups(ID)).unwrap().all.into_iter().rfind(|b| b.sort == Sort::Safety).unwrap();
    assert_eq!(compare().surplus, [oldest.file]);

    // On a machine that knows nothing of this game yet, the places in a backup are only its own claim.
    fs::remove_file(w.data().join("saves.json")).unwrap();
    assert_eq!(compare().unfamiliar, places);
    w.restore(&backup, &places, &Quiet).unwrap();
    assert!(compare().unfamiliar.is_empty(), "now the user has agreed to them");
}

#[test]
fn a_missing_drive_is_said_and_never_replaced_silently() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let places = [folder(&roaming("Ox"))];
    let own = w.back_up(&places).unwrap();
    let card = w.dir.path().join("media/card");
    fs::create_dir_all(&card).unwrap();
    w.with(|s| s.choose_spot(&card)).unwrap();
    let on_card = w.back_up(&places).unwrap();
    assert!(on_card.file.starts_with(card.canonicalize().unwrap()));
    assert_eq!(w.with(|s| s.backups(ID)).unwrap().all.len(), 2, "those of every place");

    let away = w.dir.path().join("away");
    fs::rename(&card, &away).unwrap();
    let Err(Trouble::DriveMissing(path)) = w.back_up(&places) else { panic!() };
    assert!(path.ends_with("card/MachineCove saves"));
    assert!(matches!(w.restore(&own, &places, &Quiet), Err(Trouble::DriveMissing(_))));
    let here = w.with(|s| s.back_up(&w.ox(), &places, true, &Quiet)).unwrap();
    assert!(here.file.starts_with(w.data()));
    let shelf = w.with(|s| s.backups(ID)).unwrap();
    assert_eq!((shelf.all.len(), shelf.missing.len()), (2, 1));
    assert!(w.with(|s| s.spot()).unwrap().path().starts_with(card.parent().unwrap()), "this once, not for good");

    // It comes back under another name.
    fs::rename(&away, w.dir.path().join("media/card1")).unwrap();
    let shelf = w.with(|s| s.backups(ID)).unwrap();
    assert_eq!((shelf.all.len(), shelf.missing.len()), (3, 0));
    assert!(w.back_up(&places).unwrap().file.to_str().unwrap().contains("card1"));

    w.with(|s| s.use_own_spot()).unwrap();
    assert!(w.back_up(&places).unwrap().file.starts_with(w.data()));
    assert_eq!(w.with(|s| s.backups(ID)).unwrap().all.len(), 5, "the card is not forgotten");
}

#[test]
fn only_one_at_a_time() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let places = [folder(&roaming("Ox"))];
    w.back_up(&places).unwrap();
    let other = fs::File::open(w.data().join("saves.lock")).unwrap();
    other.lock().unwrap();
    assert!(why(w.back_up(&places).unwrap_err()).contains("busy"));
    drop(other);
    w.back_up(&places).unwrap();
}

#[test]
fn an_interrupted_restore_is_settled_first_and_its_backups_stay() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "then");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    w.save(&roaming("Ox/a.sav"), "now");
    struct Dead;
    struct Dies;
    impl Watch for Dies {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping {
                std::panic::panic_any(Dead);
            }
            Ok(())
        }
    }
    let run = || w.restore(&backup, &places, &Dies);
    // The second time with the journal of the first, at the first step of the swap.
    let ended = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    assert!(ended.is_err_and(|e| e.is::<Dead>()));
    assert_eq!(w.with(|s| s.unfinished()).unwrap(), [(ID, "Ox".to_string())]);
    for b in w.with(|s| s.backups(ID)).unwrap().all {
        assert!(w.with(|s| s.delete(ID, &b)).is_err(), "it may still be needed");
    }
    w.playing.set(Playing::Yes);
    let waiting = w.with(|s| s.settle_all(&|_| None, &Quiet)).unwrap();
    assert_eq!(waiting.len(), 1);
    w.playing.set(Playing::No);
    w.with(|s| s.settle_all(&|_| None, &Quiet)).unwrap();
    assert!(w.with(|s| s.unfinished()).unwrap().is_empty());
    assert_eq!(fs::read_to_string(w.prefix.drive.join(roaming("Ox/a.sav"))).unwrap(), "now");
    w.with(|s| s.delete(ID, &backup)).unwrap();
}

#[test]
fn only_backups_of_this_game_can_be_deleted_or_kept() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let backup = w.back_up(&[folder(&roaming("Ox"))]).unwrap();
    assert!(w.with(|s| s.delete(8, &backup)).is_err() && backup.file.exists());
    w.with(|s| s.delete(ID, &backup)).unwrap();
    assert!(!backup.file.exists());
}

#[test]
fn damaged_notes_are_an_error_and_stay() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    fs::create_dir_all(w.data()).unwrap();
    for bad in ["{", r#"{"version":9}"#] {
        fs::write(w.data().join("saves.json"), bad).unwrap();
        assert!(w.back_up(&[folder(&roaming("Ox"))]).is_err());
        assert_eq!(fs::read_to_string(w.data().join("saves.json")).unwrap(), bad);
    }
}

#[test]
fn the_list_is_asked_about_once() {
    let w = World::new();
    assert_eq!(w.with(|s| s.list_state()).unwrap(), ListState::NeverAsked);
    w.with(|s| s.decline_list()).unwrap();
    assert_eq!(w.with(|s| s.list_state()).unwrap(), ListState::Declined);
    w.list(OX);
    assert!(matches!(w.with(|s| s.list_state()).unwrap(), ListState::There { games: 1201, .. }));
    w.with(|s| s.forget_list()).unwrap();
    assert_eq!(w.with(|s| s.list_state()).unwrap(), ListState::Declined);
    assert!(list::List::load(&w.data()).unwrap().is_none());
}

#[test]
fn choosing_a_folder_shows_only_what_may_be_chosen() {
    let w = World::new();
    w.save(&roaming("Ox/deep/a.sav"), "a");
    w.save("windows/system32/x.dll", "x");
    fs::create_dir_all(w.game().join(".machinecove-restore-1")).unwrap();
    fs::create_dir_all(w.game().join("Saves")).unwrap();
    std::os::unix::fs::symlink("/", w.prefix.drive.join("link")).unwrap();
    let inside = |root, path: &str| w.with(|s| s.folders(&w.ox(), root, path)).unwrap();
    assert_eq!(inside(Root::Proton, ""), ["Program Files (x86)", "ProgramData", "users"]);
    assert_eq!(inside(Root::Proton, &roaming("Ox")), ["deep"]);
    assert_eq!(inside(Root::Game, ""), ["Saves"]);
    assert!(w.with(|s| s.folders(&w.ox(), Root::Proton, "../..")).is_err());
    let found = w.with(|s| s.measure(&w.ox(), &folder(&roaming("Ox")), &Quiet)).unwrap();
    assert_eq!((found.files, found.bytes, found.ticked), (1, 1, true));
}

#[test]
fn a_restore_is_refused_if_the_saves_changed_since_the_user_looked() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "then");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    let seen = w.compare(&backup);
    w.save(&roaming("Ox/a.sav"), "played on");
    let e = why(w.with(|s| s.restore(&w.ox(), &backup, &places, &seen, false, &Quiet)).unwrap_err());
    assert!(e.contains("Look again"), "{e}");
    assert_eq!(fs::read_to_string(w.prefix.drive.join(roaming("Ox/a.sav"))).unwrap(), "played on");
    w.restore(&backup, &places, &Quiet).unwrap();
}

#[test]
fn copies_that_go_are_named_even_if_the_chosen_drive_is_missing() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    for _ in 0..5 {
        w.restore(&backup, &places, &Quiet).unwrap();
    }
    let card = w.dir.path().join("media/card");
    fs::create_dir_all(&card).unwrap();
    w.with(|s| s.choose_spot(&card)).unwrap();
    assert!(w.compare(&backup).surplus.is_empty(), "the card has none");
    fs::rename(&card, w.dir.path().join("away")).unwrap();
    let seen = w.compare(&backup);
    assert_eq!(seen.surplus.len(), 1);
    w.with(|s| s.restore(&w.ox(), &backup, &places, &seen, true, &Quiet)).unwrap();
    assert!(!seen.surplus[0].exists(), "that is the one that went");
}

#[test]
fn work_that_is_done_counts_even_if_it_cannot_be_remembered() {
    use std::os::unix::fs::PermissionsExt;
    /// From the first check on, no notes can be written.
    struct Closes(PathBuf);
    impl Watch for Closes {
        fn step(&self, step: Step) -> Result<()> {
            if matches!(step, Step::Checking { .. }) {
                fs::set_permissions(&self.0, fs::Permissions::from_mode(0o555)).unwrap();
            }
            Ok(())
        }
    }
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    let made = w.with(|s| s.back_up(&w.ox(), &[folder(&roaming("Ox"))], false, &Closes(w.data())));
    fs::set_permissions(w.data(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(made.unwrap().file.exists());
}

#[test]
fn links_are_named_for_each_place_and_added_places_are_looked_at_again() {
    let w = World::new();
    w.save(&roaming("Ox/settings.ini"), "s");
    std::os::unix::fs::symlink("/elsewhere", w.prefix.drive.join(roaming("Ox/Saves"))).unwrap();
    let survey = w.survey();
    assert_eq!(survey.found[0].skipped, [(Root::Proton, roaming("Ox/Saves"))]);
    write(w.game().join("mine/a.sav"), "abc").unwrap();
    let added = [Place { root: Root::Game, path: "mine".into(), kind: Kind::Folder }];
    let survey = w.with(|s| s.survey(&w.ox(), &added, &Quiet)).unwrap();
    let mine = survey.found.iter().find(|f| f.place == added[0]).unwrap();
    assert!(mine.ticked && mine.bytes == 3);
}

#[test]
fn damaged_notes_can_be_put_aside_but_not_those_of_a_newer_version() {
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "a");
    w.back_up(&[folder(&roaming("Ox"))]).unwrap();
    let notes = w.data().join("saves.json");
    fs::write(&notes, r#"{"version": 99}"#).unwrap();
    assert!(!w.with(|s| s.has_damaged_notes()));
    w.with(|s| s.start_new_notes()).unwrap();
    assert!(notes.exists());
    fs::write(&notes, "{").unwrap();
    assert!(w.with(|s| s.has_damaged_notes()) && w.with(|s| s.spot()).is_err());
    w.with(|s| s.start_new_notes()).unwrap();
    let kept = fs::read_dir(w.data()).unwrap().any(|e| e.unwrap().file_name().to_str().unwrap().contains("damaged"));
    assert!(kept && w.with(|s| s.spot()).is_ok() && w.with(|s| s.backups(ID)).unwrap().all.len() == 1);
}

#[test]
fn a_copy_on_a_missing_card_is_kept_as_soon_as_it_is_back() {
    struct Dies;
    impl Watch for Dies {
        fn step(&self, step: Step) -> Result<()> {
            if step == Step::Swapping { std::panic::resume_unwind(Box::new(())) } else { Ok(()) }
        }
    }
    let w = World::new();
    w.save(&roaming("Ox/a.sav"), "then");
    let places = [folder(&roaming("Ox"))];
    let backup = w.back_up(&places).unwrap();
    let (card, away) = (w.dir.path().join("media/card"), w.dir.path().join("away"));
    fs::create_dir_all(&card).unwrap();
    w.with(|s| s.choose_spot(&card)).unwrap();
    w.save(&roaming("Ox/a.sav"), "now");
    let dead = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| w.restore(&backup, &places, &Dies)));
    assert!(dead.is_err() && w.with(|s| s.unfinished()).unwrap().len() == 1);

    fs::rename(&card, &away).unwrap();
    assert!(matches!(w.with(|s| s.give_up(ID, false)).unwrap(), GivenUp::Missing(_)));
    assert_eq!(w.with(|s| s.unfinished()).unwrap().len(), 1, "nothing is given up without a yes");
    assert!(matches!(w.with(|s| s.give_up(ID, true)).unwrap(), GivenUp::Without(_)));
    assert!(w.with(|s| s.unfinished()).unwrap().is_empty());

    fs::rename(&away, w.dir.path().join("media/card1")).unwrap();
    for n in 0..6 {
        w.save(&roaming("Ox/a.sav"), &format!("played {n}"));
        w.restore(&backup, &places, &Quiet).unwrap();
    }
    let all = w.with(|s| s.backups(ID)).unwrap().all;
    let own: Vec<_> = all.iter().filter(|b| b.sort == Sort::Own && b.file != backup.file).collect();
    assert_eq!((own.len(), own[0].details.as_ref().unwrap().bytes()), (1, 3), "{all:?}");
}
