//! What the records of installs change in the list of games: a new game can be added at once, and one whose install was
//! interrupted cannot be added at all.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::detect::Verdict;
use machinecove_core::gog::Bits::B64;
use machinecove_core::gog::Wants;
use machinecove_engine::album::Album;
use machinecove_engine::control::{Mode, State, SteamControl};
use machinecove_engine::cove::Cove;
use machinecove_engine::errand::{Errand, perform};
use machinecove_engine::installs::read::{Memory, read};
use machinecove_engine::installs::{Case, Decision, Done, Installs, Order, Step, WORK_FOLDER, Watch, WorkCopy};
use machinecove_engine::library::Library;
use machinecove_engine::live::Shown;
use machinecove_engine::offer::Offer;
use machinecove_engine::plan::{Change, Choice, Options, Plan, Status, TakeOver, plan};
use machinecove_engine::scan::{Found, ScanOptions, ScanResult, scan};
use machinecove_engine::settings::Settings;
use machinecove_engine::steam::Steam;
use machinecove_engine::web::{Download, Lookups};
use machinecove_engine::{Error, Result};
use machinecove_testkit::setup::FakeSetup;
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, ForeignShortcut, RECENT_USER, gog_notes, write};
use serde_json::Value;
use std::cell::Cell;
use std::fs::{self, File};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const CAVE: &str = "1000000001";
const TITLE: &str = "Dark Cave";

fn cave() -> FakeSetup {
    FakeSetup::gog(CAVE, TITLE)
        .version("1.4")
        .build_id("77")
        .info(&gog_notes(TITLE, CAVE, CAVE, Some(("play.exe", "", "-windowed"))))
        .file("play.exe", &FakeExe::gui().build())
        .file("data/maps.dat", b"maps")
}

struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

/// Fails right after the game got its name.
#[derive(Default)]
struct AfterTheRename(Cell<u32>);

impl Watch for AfterTheRename {
    fn step(&self, step: Step) -> Result<()> {
        self.0.set(self.0.get() + u32::from(step == Step::Placing));
        if self.0.get() < 3 { Ok(()) } else { Err(Error::new("a pretend failure")) }
    }
}

struct World {
    dir: TempDir,
    data: PathBuf,
    games: PathBuf,
    fake: FakeSteam,
    library: Library,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let (data, games) = (dir.path().join("data"), dir.path().join("Games"));
        fs::create_dir(&games).unwrap();
        Self { data, games, fake, library: Library::default(), dir }
    }

    /// A game whose install was interrupted once it had its name, and that lost a file.
    fn interrupted() -> (Self, PathBuf) {
        let w = Self::new();
        let place = w.complete_but_not_noted();
        fs::remove_file(place.join("data/maps.dat")).unwrap();
        (w, place)
    }

    fn complete_but_not_noted(&self) -> PathBuf {
        self.install_with(&cave(), &AfterTheRename::default()).unwrap_err();
        let place = self.games.join(TITLE);
        assert!(place.join("play.exe").is_file());
        place
    }

    fn installs<T>(&self, f: impl FnOnce(&Installs) -> T) -> T {
        let folders = [self.games.clone()];
        f(&Installs { data: &self.data, folders: &folders, free: &|_| Ok(u64::MAX), now: &SystemTime::now })
    }

    fn install_with(&self, setup: &FakeSetup, watch: &dyn Watch) -> Result<Done> {
        let folder = self.games.join("Setups");
        fs::create_dir_all(&folder).unwrap();
        let setup = read(&setup.write(&folder, "setup").unwrap(), Duration::ZERO, &Memory::default()).unwrap();
        let wants = Wants { language: "en-US".into(), bits: B64 };
        let order = Order { setups: vec![setup], root: self.games.clone(), wants, delete_installers: false };
        self.installs(|installs| installs.install(&order, watch))
    }

    fn install(&self) -> PathBuf {
        self.install_with(&cave(), &Quiet).unwrap().place
    }

    /// The only record.
    fn record(&self) -> PathBuf {
        let mut all: Vec<_> = fs::read_dir(self.data.join("installs")).unwrap().map(|e| e.unwrap().path()).collect();
        assert_eq!(all.len(), 1, "{all:?}");
        all.remove(0)
    }

    fn id(&self) -> String {
        self.record().file_stem().unwrap().to_str().unwrap().into()
    }

    fn change_record(&self, change: impl FnOnce(&mut Value)) {
        let mut record: Value = serde_json::from_slice(&fs::read(self.record()).unwrap()).unwrap();
        change(&mut record);
        fs::write(self.record(), record.to_string()).unwrap();
    }

    /// Makes an unfinished copy of the only install.
    fn put_copy(&self) -> PathBuf {
        let work = self.games.join(format!("{WORK_FOLDER}{}", self.id()));
        write(work.join("play.exe"), FakeExe::gui().build()).unwrap();
        work
    }

    /// As long as this lives, another copy of MachineCove seems to be at work.
    fn hold_lock(&self) -> File {
        let file = File::create(self.data.join("installs.lock")).unwrap();
        file.try_lock().unwrap();
        file
    }

    /// Just as the window, the errand and the command line do it.
    fn scan(&self) -> ScanResult {
        scan(std::slice::from_ref(&self.games), &ScanOptions::usual(&self.data)).remove(0)
    }

    /// The same, long after everything was copied.
    fn scan_later(&self) -> ScanResult {
        let options = ScanOptions { settle: Duration::ZERO, ..ScanOptions::usual(&self.data) };
        scan(std::slice::from_ref(&self.games), &options).remove(0)
    }

    #[track_caller]
    fn verdict(&self, place: &Path) -> Verdict {
        at(&self.scan(), place).detection.verdict.clone()
    }

    fn plan(&self, scan: ScanResult, options: &Options) -> Plan {
        plan(&Steam::open(&self.fake.root).unwrap(), RECENT_USER, &self.library, &[scan], options).unwrap()
    }

    fn apply(&mut self, plan: &Plan) {
        fs::write(self.fake.shortcuts(RECENT_USER), &plan.shortcuts.after).unwrap();
        fs::write(self.fake.config(), &plan.config.after).unwrap();
        self.library = plan.library.clone();
    }

    /// Asks the errand to make the changes with this fingerprint, a moment after the window showed them.
    fn send(&self, seen: &str) -> Result<String> {
        let steam = Steam::open(&self.fake.root).unwrap();
        let album = Album::new(&self.data, &self.dir.path().join("cache"), &Lookups::new(false));
        let (user, data) = (RECENT_USER, self.data.as_path());
        let cove = Cove { steam: &steam, user, data, album: &album, web: &NoInternet, control: &NoSteam };
        let mut settings = Settings::default();
        settings.folders.push(self.games.clone());
        std::thread::sleep(Duration::from_millis(1100));
        perform(&cove, &settings, &Errand::Apply(seen.into()), &mut |_| {})
    }
}

struct NoInternet;

impl Download for NoInternet {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        Err(Error::new("offline"))
    }
}

struct NoSteam;

impl SteamControl for NoSteam {
    fn show(&self, _: &[Shown]) -> Result<()> {
        Err(Error::new("closed"))
    }
    fn state(&self) -> Result<State> {
        Ok(State { mode: Mode::Desktop, steam_running: false, game_running: false })
    }
    fn ask_to_close(&self) -> Result<()> {
        Ok(())
    }
    fn start(&self) -> Result<()> {
        Ok(())
    }
    fn wait(&self, _: Duration) {}
}

#[track_caller]
fn at<'a>(scan: &'a ScanResult, place: &Path) -> &'a Found {
    scan.games.iter().find(|g| g.place == place).unwrap_or_else(|| panic!("{place:?} is not in {:#?}", scan.games))
}

fn offer(scan: &ScanResult) -> Option<&Offer> {
    scan.games.iter().find_map(|g| g.installer.as_ref())
}

fn is_copying(verdict: &Verdict) -> bool {
    matches!(verdict, Verdict::StillCopying(_))
}

/// Long enough for the clock that files get their times from, which is not as fine as the other one.
fn a_moment() {
    std::thread::sleep(Duration::from_millis(30));
}

// ---- finished installs

#[test]
fn a_game_can_be_added_right_after_it_was_installed() {
    let w = World::new();
    let place = w.install();
    let scan = w.scan();
    let found = at(&scan, &place);
    assert_eq!((&found.detection.verdict, &found.install), (&Verdict::Sure, &None));
    // Without the record, it would still be copying.
    let usual = scan_with(&w, &ScanOptions::default());
    assert!(is_copying(&at(&usual, &place).detection.verdict));
}

fn scan_with(w: &World, options: &ScanOptions) -> ScanResult {
    scan(std::slice::from_ref(&w.games), options).remove(0)
}

#[test]
fn the_errand_adds_what_the_window_showed_a_second_after_an_install() {
    let w = World::new();
    w.install();
    let seen = w.plan(w.scan(), &Settings::default().options());
    assert!(matches!(&seen.changes[..], [Change::Add { title, .. }] if title == TITLE), "{:?}", seen.changes);
    assert_eq!(w.send(&seen.fingerprint()).unwrap(), told_of_one());
    let list = fs::read(w.fake.shortcuts(RECENT_USER)).unwrap();
    assert!(list.windows(TITLE.len()).any(|name| name == TITLE.as_bytes()));
}

fn told_of_one() -> &'static str {
    "1 change was made in Steam. You can take this back in the menu."
}

#[test]
fn window_and_errand_agree_when_records_cannot_be_read() {
    // One record is damaged, and the other one still counts.
    let w = World::new();
    w.install();
    write(w.data.join("installs/broken.json"), "{").unwrap();
    let seen = w.plan(w.scan(), &Settings::default().options());
    assert_eq!(seen.changes.len(), 1);
    assert_eq!(w.send(&seen.fingerprint()).unwrap(), told_of_one());

    // The game's own record is damaged, or none can be read: it is judged by its files, which are new.
    let ruins: [fn(&World); 2] = [
        |w| fs::write(w.record(), "{").unwrap(),
        |w| {
            fs::remove_dir_all(w.data.join("installs")).unwrap();
            fs::write(w.data.join("installs"), "no folder").unwrap();
        },
    ];
    for ruin in ruins {
        let w = World::new();
        let place = w.install();
        ruin(&w);
        assert!(is_copying(&w.verdict(&place)));
        let seen = w.plan(w.scan(), &Settings::default().options());
        assert_eq!(seen.changes, []);
        w.send(&seen.fingerprint()).unwrap();
    }
}

#[test]
fn a_change_after_the_install_counts_as_copying_again() {
    let changes: [fn(&Path); 3] = [
        |place| fs::write(place.join("play.exe"), FakeExe::gui().product("Newer").build()).unwrap(),
        |place| fs::write(place.join("data/more.dat"), "a new file").unwrap(),
        |place| fs::write(place.join("more.filepart"), "x").unwrap(),
    ];
    for change in changes {
        let w = World::new();
        let place = w.install();
        assert_eq!(w.verdict(&place), Verdict::Sure);
        // Within the same second, as a rule.
        a_moment();
        change(&place);
        assert!(is_copying(&w.verdict(&place)));
    }
}

#[test]
fn a_folder_that_was_replaced_is_judged_by_its_own_files() {
    let w = World::new();
    let place = w.install();
    let notes = place.join(format!("goggame-{CAVE}.info"));
    // Later than any change, so that times cannot give anything away.
    let finish_now = || {
        a_moment();
        let state = serde_json::json!({ "finished": { "at": SystemTime::now() } });
        w.change_record(|record| record["state"] = state);
    };
    fs::write(&notes, fs::read(&notes).unwrap()).unwrap();
    finish_now();
    assert_eq!(w.verdict(&place), Verdict::Sure);
    fs::write(&notes, fs::read_to_string(&notes).unwrap().replace("77", "78")).unwrap();
    finish_now();
    assert!(is_copying(&w.verdict(&place)));

    let w = World::new();
    let place = w.install();
    fs::rename(&place, w.games.join("Renamed")).unwrap();
    assert!(is_copying(&w.verdict(&w.games.join("Renamed"))));
    // The same version, copied back.
    write(place.join(format!("goggame-{CAVE}.info")), gog_notes(TITLE, CAVE, CAVE, None)).unwrap();
    a_moment();
    write(place.join("play.exe"), FakeExe::gui().build()).unwrap();
    assert!(is_copying(&w.verdict(&place)));
}

#[test]
fn a_record_from_the_future_says_nothing() {
    let w = World::new();
    let place = w.install();
    // The clock was wrong during the install and is right again. Otherwise no change would count until then.
    let state = serde_json::json!({ "finished": { "at": SystemTime::now() + Duration::from_secs(3600) } });
    w.change_record(|record| record["state"] = state);
    assert!(is_copying(&w.verdict(&place)));
}

#[test]
fn a_game_is_known_however_its_folder_is_reached() {
    let w = World::new();
    let place = w.install();
    let link = w.dir.path().join("link");
    symlink(&w.games, &link).unwrap();
    let options = || ScanOptions::usual(&w.data);
    let found = scan(std::slice::from_ref(&link), &options()).remove(0);
    assert_eq!(at(&found, &link.join(TITLE)).detection.verdict, Verdict::Sure);
    // From further above, the games folder looks like one game.
    fs::remove_dir_all(w.games.join("Setups")).unwrap();
    let above = w.dir.path().join("above");
    fs::create_dir_all(above.join("Shelf")).unwrap();
    let outer = |w: &World| scan(std::slice::from_ref(&above), &ScanOptions::usual(&w.data)).remove(0);
    fs::remove_file(&link).unwrap();
    symlink(&w.games, above.join("Linked")).unwrap();
    // The games folder itself changed after the install, when the installers went.
    assert!(is_copying(&at(&outer(&w), &above.join("Linked")).detection.verdict));
    // An interrupted game cannot be added from there either.
    interrupt(&w, &place);
    assert_eq!(at(&outer(&w), &above.join("Linked")).detection.verdict, Verdict::Interrupted);
    // Nor from inside.
    let inside = scan(std::slice::from_ref(&place), &options()).remove(0);
    assert_eq!(at(&inside, &place.join("play.exe")).detection.verdict, Verdict::Interrupted);
}

/// As if the last step was never taken, and a file was lost.
fn interrupt(w: &World, place: &Path) {
    w.change_record(|record| record["state"] = "placing".into());
    fs::remove_file(place.join("data/maps.dat")).unwrap();
}

#[test]
fn the_version_that_is_there_is_named_if_machinecove_installed_it() {
    let w = World::new();
    let place = w.install();
    let newer = gog_notes(TITLE, CAVE, CAVE, None).replace("77", "78");
    cave().version("1.5").build_id("78").info(&newer).write(&w.games.join("Setups"), "setup").unwrap();
    let scan = w.scan_later();
    let Some(Offer::Update { installed, version, .. }) = offer(&scan) else { panic!("{:#?}", scan.games) };
    assert_eq!((installed, version.as_deref()), (&place, Some("1.4")));
    fs::remove_file(w.record()).unwrap();
    let scan = w.scan_later();
    assert!(matches!(offer(&scan), Some(Offer::Update { version: None, .. })));
}

// ---- interrupted installs

#[test]
fn an_interrupted_install_is_no_game_yet_and_its_installer_is_needed() {
    let (w, place) = World::interrupted();
    for scan in [w.scan(), w.scan_later()] {
        let found = at(&scan, &place);
        assert_eq!((&found.detection.verdict, &found.exe), (&Verdict::Interrupted, &None));
        let install = found.install.as_ref().unwrap();
        assert_eq!((&install.id, &install.what), (&w.id(), &Case::Interrupted { copy: None }));
        assert_eq!(scan.asides, []);
    }
    assert!(matches!(offer(&w.scan_later()), Some(Offer::Ready { .. })));

    // Whatever the user chose before is kept, and does nothing until the user has decided.
    let choice = Choice { include: Some(true), exe: Some(place.join("play.exe")), ..Choice::default() };
    let eager = Options {
        include_uncertain: true,
        take_over: TakeOver::All,
        add_back: true,
        remove_missing: true,
        choices: [(place.clone(), choice)].into(),
        ..Options::default()
    };
    let plan = w.plan(w.scan_later(), &eager);
    assert_eq!((&plan.changes, &plan.library), (&vec![], &w.library));
    let listed = plan.games.iter().find(|g| g.place == place).unwrap();
    assert_eq!(listed.status, Status::NotReady("Installing was interrupted".into()));
    assert!(!listed.included && listed.install.is_some());

    w.installs(|i| i.decide(&w.id(), Decision::KeepFolder, &Quiet)).unwrap();
    let scan = w.scan_later();
    assert_eq!((&at(&scan, &place).detection.verdict, &at(&scan, &place).install), (&Verdict::Sure, &None));
    assert_eq!(offer(&scan), None, "now it counts as installed");
    assert_eq!(w.plan(scan, &eager).changes.len(), 1);
}

#[test]
fn an_interrupted_game_that_is_in_steam_stays_there() {
    let mut w = World::new();
    let place = w.install();
    let added = w.plan(w.scan(), &Options::default());
    w.apply(&added);
    interrupt(&w, &place);
    // Also if the user wanted it out before, which waits as well.
    for include in [None, Some(true), Some(false)] {
        let choice = Choice { include, title: Some("Mine".into()), ..Choice::default() };
        let options = Options { remove_missing: true, choices: [(place.clone(), choice)].into(), ..Options::default() };
        let plan = w.plan(w.scan(), &options);
        assert_eq!(plan.changes, [], "{include:?}");
        assert_eq!(plan.shortcuts.before, plan.shortcuts.after);
        let listed = plan.games.iter().find(|g| g.place == place).unwrap();
        assert!(matches!(listed.status, Status::InSteam(_)) && listed.included, "{listed:?}");
        assert!(listed.install.is_some());
    }

    // The user took it out of Steam. It is not added again either.
    fs::write(w.fake.shortcuts(RECENT_USER), &added.shortcuts.before).unwrap();
    let plan = w.plan(w.scan(), &Options { add_back: true, ..Options::default() });
    assert_eq!(plan.changes, []);
    assert!(plan.games.iter().any(|g| g.status == Status::NotReady("Installing was interrupted".into())));
}

#[test]
fn a_shortcut_of_the_users_own_to_an_interrupted_game_is_left_alone() {
    let (w, place) = World::interrupted();
    let exe = format!("\"{}\"", place.join("play.exe").display());
    let entry = ForeignShortcut { app_id: 0x9999_0001, name: "My Cave".into(), exe, ..Default::default() };
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&[entry])).unwrap();
    let choice = Choice { include: Some(true), ..Choice::default() };
    let options = Options { take_over: TakeOver::All, choices: [(place.clone(), choice)].into(), ..Options::default() };
    let plan = w.plan(w.scan(), &options);
    assert_eq!((plan.changes, plan.library), (vec![], w.library.clone()));
    let listed = plan.games.iter().find(|g| g.place == place).unwrap();
    assert_eq!((&listed.status, listed.included), (&Status::ByHand(0x9999_0001), false));
}

#[test]
fn a_kept_folder_is_a_game_like_any_other_and_its_copy_is_known() {
    let (w, place) = World::interrupted();
    let copy = w.put_copy();
    let both = w.scan();
    assert!(matches!(&at(&both, &place).install, Some(i) if matches!(i.what, Case::Interrupted { copy: Some(_) })));

    w.installs(|i| i.decide(&w.id(), Decision::KeepFolder, &Quiet)).unwrap();
    let scan = w.scan_later();
    let found = at(&scan, &place);
    assert_eq!(found.detection.verdict, Verdict::Sure);
    let what = &found.install.as_ref().unwrap().what;
    assert!(matches!(what, Case::Leftover(WorkCopy { place, .. }) if *place == copy), "{what:?}");
    assert_eq!(offer(&scan), None);
    assert!(scan.asides.iter().all(|aside| aside.place != copy), "the copy is no stranger");
    let plan = w.plan(scan, &Options::default());
    assert_eq!(plan.changes.len(), 1);
    assert!(plan.games.iter().any(|g| g.included && g.install.is_some()));
}

#[test]
fn a_game_counts_while_its_installer_is_half_deleted_and_what_is_left_is_known() {
    let w = World::new();
    let place = w.install();
    w.change_record(|record| record["state"] = serde_json::json!({ "clearing": record["state"]["finished"] }));
    let exe = w.games.join("Setups/setup.exe");
    let scan = w.scan();
    let found = at(&scan, &place);
    assert_eq!(found.detection.verdict, Verdict::Sure, "it can be added at once");
    let what = &found.install.as_ref().unwrap().what;
    assert!(matches!(what, Case::InstallerLeft(rest) if rest.files == [exe.clone()]), "{what:?}");
    assert!(w.plan(scan, &Options::default()).games.iter().any(|g| g.included && g.install.is_some()));

    // Another copy may be deleting it at this moment, so there is nothing to decide.
    let lock = w.hold_lock();
    let scan = w.scan();
    assert_eq!((&at(&scan, &place).detection.verdict, &at(&scan, &place).install), (&Verdict::Sure, &None));
    drop(lock);

    fs::remove_file(exe).unwrap();
    let scan = w.scan();
    assert_eq!((&at(&scan, &place).detection.verdict, &at(&scan, &place).install), (&Verdict::Sure, &None));
}

#[test]
fn a_game_with_all_its_files_is_judged_like_any_other_before_it_is_settled() {
    let w = World::new();
    let place = w.complete_but_not_noted();
    let scan = w.scan_later();
    assert_eq!((&at(&scan, &place).detection.verdict, &at(&scan, &place).install), (&Verdict::Sure, &None));
    assert_eq!(offer(&scan), None);
    assert!(is_copying(&w.verdict(&place)));
    w.installs(|i| i.settle(&Quiet)).unwrap();
    assert_eq!(w.verdict(&place), Verdict::Sure);
}

#[test]
fn an_interrupted_game_does_not_split_into_its_folders() {
    let w = World::new();
    let setup = FakeSetup::gog(CAVE, TITLE).file("north/north.exe", &FakeExe::gui().build());
    let setup = setup.file("south/south.exe", &FakeExe::gui().build()).file("read.dat", b"read");
    w.install_with(&setup, &AfterTheRename::default()).unwrap_err();
    let place = w.games.join(TITLE);
    for entry in fs::read_dir(&place).unwrap().flatten().filter(|e| e.path().is_file()) {
        fs::remove_file(entry.path()).unwrap();
    }
    assert_eq!(w.verdict(&place), Verdict::Interrupted);
}

#[test]
fn an_interrupted_game_does_not_hold_back_the_others_beside_it() {
    let (w, place) = World::interrupted();
    fs::remove_dir_all(w.games.join("Setups")).unwrap();
    write(w.games.join("Moon Quest/moon.exe"), FakeExe::gui().product("Moon Quest").build()).unwrap();
    let options = ScanOptions { settle: Duration::ZERO, ..ScanOptions::usual(&w.data) };
    let above = scan(&[w.dir.path().to_path_buf()], &options).remove(0);
    assert_eq!(at(&above, &place).detection.verdict, Verdict::Interrupted);
    assert_eq!(at(&above, &w.games.join("Moon Quest")).detection.verdict, Verdict::Sure);
}

// ---- while another copy is at work

#[test]
fn while_another_copy_is_at_work_a_game_is_being_installed() {
    let (w, place) = World::interrupted();
    let lock = w.hold_lock();
    let scan = w.scan();
    assert_eq!((&at(&scan, &place).detection.verdict, &at(&scan, &place).install), (&Verdict::Installing, &None));
    let plan = w.plan(scan, &Options { include_uncertain: true, ..Options::default() });
    assert_eq!(plan.changes, []);
    assert!(plan.games.iter().any(|g| g.status == Status::NotReady("Installing".into())));
    drop(lock);
    assert_eq!(w.verdict(&place), Verdict::Interrupted);

    let w = World::new();
    let place = w.complete_but_not_noted();
    let _lock = w.hold_lock();
    assert_eq!(w.verdict(&place), Verdict::Installing);
    assert_eq!(offer(&w.scan_later()), None, "nobody needs its installer now");
}

#[test]
fn a_finished_game_does_not_care_who_is_at_work() {
    let w = World::new();
    let place = w.install();
    let _lock = w.hold_lock();
    assert_eq!(w.verdict(&place), Verdict::Sure);
}

// ---- what cannot be understood

#[test]
fn records_and_work_folders_that_nobody_understands_are_named() {
    let w = World::new();
    w.install();
    let (broken, newer) = (w.data.join("installs/broken.json"), w.data.join("installs/newer.json"));
    write(&broken, "{").unwrap();
    write(&newer, r#"{ "format": 2 }"#).unwrap();
    let stranger = w.games.join(format!("{WORK_FOLDER}7f"));
    write(stranger.join("play.exe"), FakeExe::gui().build()).unwrap();

    let problems = ScanOptions::usual(&w.data).noted.problems().to_vec();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems[0].starts_with(broken.to_str().unwrap()) && problems[0].contains("damaged"), "{problems:?}");
    assert!(problems[1].starts_with(newer.to_str().unwrap()) && problems[1].contains("newer"), "{problems:?}");
    let asides = w.scan().asides;
    assert_eq!(asides.iter().map(|a| &a.place).collect::<Vec<_>>(), [&stranger]);
    assert_eq!(asides[0].text, "looks like an unfinished install, but no record says so, so it is left alone");
    assert!(stranger.join("play.exe").is_file() && broken.is_file() && newer.is_file());

    // The folder may belong to what the other copy is doing.
    let _lock = w.hold_lock();
    assert_eq!(w.scan().asides, []);
}

#[test]
fn a_folder_of_records_that_cannot_be_read_is_named_once() {
    let w = World::new();
    write(w.data.join("installs"), "no folder").unwrap();
    let problems = ScanOptions::usual(&w.data).noted.problems().to_vec();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].starts_with(w.data.join("installs").to_str().unwrap()), "{problems:?}");
}

#[test]
fn without_any_install_nothing_is_made() {
    let w = World::new();
    write(w.games.join("Moon Quest/moon.exe"), FakeExe::gui().product("Moon Quest").build()).unwrap();
    assert!(is_copying(&w.verdict(&w.games.join("Moon Quest"))));
    assert!(!w.data.exists());
}
