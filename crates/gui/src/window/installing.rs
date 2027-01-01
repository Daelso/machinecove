//! Installing from the window, with the real worker, a pretend Steam and pretend installers. Nothing is drawn.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use super::*;
use crate::installs::Together;
use crate::session::{Core, Ending};
use crate::sound::tests::Ear;
use machinecove_engine::album::Album;
use machinecove_engine::installs::{Case, Decision, Done, Order, Unsettled, WorkCopy};
use machinecove_engine::key::Keyring;
use machinecove_engine::steam::Steam;
use machinecove_engine::web::Lookups;
use machinecove_testkit::setup::{FakeEntry, FakeSetup};
use machinecove_testkit::{FakeExe, FakeSteam, write};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, sync_channel};

mod sounding;

const TITLE: &str = "Dark Cave";
const ID: &str = "0123456789abcdef0123456789abcdef";

struct World {
    dir: tempfile::TempDir,
}

fn cave() -> FakeSetup {
    let exe = FakeExe::gui().product(TITLE).build();
    FakeSetup::gog("1", TITLE).file("play.exe", &exe).file("data/level", &[7; 5000]).in_slices(4000)
}

impl World {
    fn new(setup: &FakeSetup) -> Self {
        let world = Self { dir: tempfile::tempdir().unwrap() };
        FakeSteam::create(&world.dir.path().join("Steam")).unwrap();
        fs::create_dir(world.games()).unwrap();
        world.put(setup);
        world.set(|_| ());
        world
    }

    fn games(&self) -> PathBuf {
        self.dir.path().join("Games")
    }

    fn data(&self) -> PathBuf {
        self.dir.path().join("data")
    }

    fn place(&self) -> PathBuf {
        self.games().join(TITLE)
    }

    fn settings(&self) -> Settings {
        Settings::load(&self.data().join("settings.json")).unwrap()
    }

    fn set(&self, change: impl FnOnce(&mut Settings)) {
        let mut settings = Settings::default();
        settings.folders = vec![self.games()];
        (settings.lookups, settings.introduced) = (false, true);
        change(&mut settings);
        fs::create_dir_all(self.data()).unwrap();
        settings.save(&self.data().join("settings.json")).unwrap();
    }

    /// Puts the installer into the games folder.
    fn put(&self, setup: &FakeSetup) {
        setup.write(&self.games(), "setup").unwrap();
    }

    /// The only record of an install that was interrupted in this state.
    fn put_record(&self, state: &str) {
        let (root, sha256) = (self.games(), "0".repeat(64));
        let record = format!(
            r#"{{ "format": 1, "id": "{ID}", "number": 1, "state": "{state}", "root": "{}", "name": "{TITLE}",
                "title": "{TITLE}", "language": "en-US", "products": [], "installers": [],
                "files": [{{ "path": "gone.dat", "size": 5, "sha256": "{sha256}" }}] }}"#,
            root.display()
        );
        write(self.data().join(format!("installs/{ID}.json")), record).unwrap();
    }

    fn work(&self) -> PathBuf {
        self.games().join(format!(".machinecove-install-{ID}"))
    }

    fn lock(&self) -> File {
        fs::create_dir_all(self.data()).unwrap();
        let lock = File::create(self.data().join("installs.lock")).unwrap();
        lock.try_lock().unwrap();
        lock
    }

    /// Every file in the games folder, with its contents.
    fn picture(&self) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
        let (mut all, mut open) = (BTreeMap::new(), vec![self.games()]);
        while let Some(folder) = open.pop() {
            for entry in fs::read_dir(&folder).unwrap() {
                let path = entry.unwrap().path();
                all.insert(path.clone(), fs::read(&path).ok());
                if path.is_dir() {
                    open.push(path);
                }
            }
        }
        all
    }

    fn records(&self) -> usize {
        fs::read_dir(self.data().join("installs")).map_or(0, |all| all.count())
    }

    fn core(&self) -> Core {
        let path = |name: &str| self.dir.path().join(name);
        let steam = Steam::open(&path("Steam")).unwrap();
        let mut core = Core::new(self.data(), &path("cache"), &path("home"), Some(steam)).unwrap();
        // Every step is told, so that the tests can do something at each one.
        core.pause = Duration::ZERO;
        // All files here are new.
        core.settle = Duration::ZERO;
        core
    }

    /// Opens the window. The worker waits with everything it says until that is heard here.
    fn open(&self) -> Desk {
        let (send, news) = sync_channel(0);
        let settings = self.settings();
        let session = Session::with(self.core(), move |news| drop(send.send(news)));
        let lookups = Lookups::new(false);
        let album = Album::new(&self.data(), &self.dir.path().join("cache"), &lookups);
        let loader = || Loader::start(album.clone(), &lookups, |_, _| ());
        let ring = Keyring::new(&self.data(), self.dir.path());
        let finder = Finder::start(album.clone(), ring, &lookups, |_, _| ());
        let ear = Ear::default();
        let window = Window::new(slint::Weak::default(), session, settings, loader(), loader(), finder, ear.sounds());
        window.session.ask(Ask::Scan);
        Desk { window, news, steps: Vec::new(), ear }
    }

    /// The same, once the list of games is there.
    fn opened(&self) -> Desk {
        let mut desk = self.open();
        desk.until(|w| w.ready && w.busy.is_none());
        desk
    }

    /// The same, with everything looked up on the installer's page.
    fn at_the_installer(&self) -> Desk {
        let mut desk = self.opened();
        let entry = desk.window.entries.iter().find(|e| e.state == State::Installer);
        let entry = entry.unwrap_or_else(|| panic!("no installer: {:#?}", desk.window.entries)).clone();
        desk.window.open(installs::page_of(&entry));
        desk.until(|w| offered(w).is_some());
        desk
    }

    fn assert_as_before(&self, before: &BTreeMap<PathBuf, Option<Vec<u8>>>, when: &str) {
        let now = self.picture();
        assert!(now == *before, "{when}: {:?}", now.keys().collect::<Vec<_>>());
        assert_eq!(self.records(), 0, "{when}");
    }
}

/// The window and what reaches it.
struct Desk {
    window: Window,
    news: Receiver<News>,
    /// What the user saw while waiting.
    steps: Vec<Wait>,
    /// What would be heard.
    ear: Ear,
}

impl Desk {
    /// Hears the next news. Fails if none comes, because then a page waits for ever.
    fn hear(&mut self) {
        let news = self.news.recv_timeout(Duration::from_secs(20)).expect("an answer");
        assert!(!matches!(news, News::Leave), "installing never leaves Gaming Mode");
        if let News::Step(step) = &news {
            self.steps.push(step.clone());
        }
        self.window.hear(news);
    }

    fn until(&mut self, is_there: impl Fn(&Window) -> bool) {
        while !is_there(&self.window) {
            self.hear();
        }
    }

    /// Until the user sees this while waiting.
    fn until_step(&mut self, words: &str) {
        self.until(|w| w.busy.as_ref().is_some_and(|wait| wait.text.starts_with(words)));
    }

    fn until_over(&mut self) {
        self.until(|w| w.busy.is_none());
    }

    fn choose(&mut self, label: &str) {
        let at = self.window.sheet.rows.iter().position(|row| row.label == label);
        self.window.choose(at.unwrap_or_else(|| panic!("{label}: {:#?}", self.window.sheet)));
    }

    fn page(&self) -> Option<&Page> {
        self.window.pages.last().map(|(page, _)| page)
    }

    fn labels(&self) -> Vec<&str> {
        self.window.sheet.rows.iter().map(|row| row.label.as_str()).collect()
    }

    fn says(&self, title: &str, words: &str) {
        let sheet = &self.window.sheet;
        assert!(sheet.title == title && sheet.text.contains(words), "{title}: {words}: {sheet:#?}");
    }

    fn game(&self, place: &Path) -> Option<&Entry> {
        self.window.entries.iter().find(|e| e.game.as_ref().is_some_and(|game| game.place == place))
    }
}

// ---- an install that nothing disturbs

#[test]
fn a_game_is_installed_and_offered_to_steam() {
    let world = World::new(&cave());
    let other = FakeExe::gui().product("Another Game").build();
    write(world.games().join("Another Game/another.exe"), other).unwrap();
    let before = world.picture();
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.says("Installing Dark Cave", "Looking at the installer");
    desk.until_over();

    // Every part of the work was told, with the file it was at.
    let mut parts: Vec<&str> = desk.steps.iter().map(|step| step.text.as_str()).collect();
    parts.dedup();
    let expected = [
        "Looking at the installer",
        "Unpacking\nFile 1 of 3",
        "Unpacking\nFile 2 of 3",
        "Unpacking\nFile 3 of 3",
        "Writing to the drive",
        "Putting the game in its place",
    ];
    assert_eq!(parts, expected);
    assert!(desk.steps.iter().all(|step| step.title == "Installing Dark Cave"));

    // The end page is the only one, and the game is in the list and ticked.
    assert_eq!(desk.window.pages.len(), 1);
    desk.says("Dark Cave is installed", "The installer is still there");
    assert_eq!(desk.labels(), ["Add to Steam now", "Later"]);
    let game = desk.game(&world.place()).unwrap();
    assert_eq!((game.state, game.ticked, game.title.as_str()), (State::Waiting, true, TITLE));
    assert_eq!(world.settings().choices[&world.place()].include, Some(true));
    assert_eq!(fs::read(world.place().join("data/level")).unwrap(), [7; 5000]);
    let now = world.picture();
    assert!(before.iter().all(|(path, contents)| now[path] == *contents), "the installer is as it was");

    desk.choose("Add to Steam now");
    assert_eq!(desk.page(), Some(&Page::Confirm));
    desk.says("Make these changes?", "Add Dark Cave");
    // "Later" leads to the list, where the game stays ticked.
    desk.window.back(1);
    desk.choose("Later");
    assert!(desk.window.pages.is_empty() && desk.game(&world.place()).unwrap().ticked);
    // The lamp is on it. On another game, pressing twice would change that one.
    assert_eq!(desk.window.lit().unwrap().title, TITLE);
}

#[test]
fn the_installer_goes_if_the_user_wants_that() {
    let world = World::new(&cave());
    world.set(|settings| settings.delete_installers = true);
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_over();
    assert!(desk.steps.iter().any(|step| step.text.starts_with("Reading it back")));
    desk.says("Dark Cave is installed", "The installer was deleted: setup");
    let left: Vec<PathBuf> = fs::read_dir(world.games()).unwrap().map(|e| e.unwrap().path()).collect();
    assert_eq!(left, [world.place()]);
}

/// A folder that is not among the user's any more, or a list that cannot be read.
#[test]
fn a_game_that_the_list_does_not_have_is_not_offered_to_steam() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    let place = PathBuf::from("/nowhere/Dark Cave");
    let exe = Some(place.join("play.exe"));
    let done = Done { place, title: TITLE.into(), exe, deleted: vec![], kept: vec![] };
    let finished = installs::Finished::new(done, offered(&desk.window).unwrap());
    desk.window.hear(News::Installs(Box::new(InstallsNews::Installed(finished))));
    desk.until_over();
    desk.says("Dark Cave is installed", "MachineCove does not find it in your games folders.");
    assert_eq!(desk.labels(), ["Look again", "Later"]);
}

/// What the row "Install" would ask for, if it is there.
fn offered(window: &Window) -> Option<&Order> {
    window.sheet.rows.iter().find_map(|row| match &row.act {
        Act::Installs(InstallsDo::Ask(InstallsAsk::Install(order))) => Some(order),
        _ => None,
    })
}

// ---- the lamp

const DELETE: &str = "Delete the installer afterwards";

impl Desk {
    /// The row that the lamp is on.
    fn lit(&self) -> &str {
        let at = self.window.pages.last().map_or(0, |(_, at)| *at);
        self.window.sheet.rows.get(at).map_or("none", |row| row.label.as_str())
    }

    fn press(&mut self, action: Action, times: usize) {
        (0..times).for_each(|_| self.window.act(action));
    }

    /// Looks through the folders again. The lamp stays on this row, whatever comes and goes.
    fn look_again_with(&mut self, lit: &str, is_there: impl Fn(&Window) -> bool) {
        self.window.session.ask(Ask::Scan);
        while !is_there(&self.window) {
            self.hear();
            assert_eq!(self.lit(), lit, "{:?}", self.labels());
        }
    }
}

/// The worker says nothing before this test listens, so the page is as the user first sees it.
#[test]
fn a_press_that_comes_before_the_answer_does_nothing() {
    let world = World::new(&cave());
    let mut desk = world.opened();
    desk.press(Action::Choose, 1);
    assert_eq!(desk.labels(), ["Folder", DELETE, "Install"]);
    desk.press(Action::Move(Step::Down), 3);
    desk.press(Action::Choose, 1);
    assert_eq!((desk.lit(), desk.window.busy.is_some()), ("Install", false));
    while offered(&desk.window).is_none() {
        assert_eq!(desk.lit(), "Install");
        desk.hear();
    }
    assert_eq!(desk.lit(), "Install");
    assert!(!offered(&desk.window).unwrap().delete_installers);
    assert_eq!(world.records(), 0);
}

#[test]
fn the_lamp_stays_on_install_when_a_dlc_comes_and_goes() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.press(Action::Move(Step::Down), 2);
    let exe = lake().write(&world.games(), "lake").unwrap();
    desk.look_again_with("Install", |w| offered(w).is_some_and(|order| order.setups.len() == 2));
    fs::remove_file(&exe).unwrap();
    desk.look_again_with("Install", |w| offered(w).is_some_and(|order| order.setups.len() == 1));
}

/// The row it was on is gone. The next one would be the switch, and whoever presses A has not read it.
#[test]
fn the_lamp_never_lands_on_the_switch_for_deleting() {
    for is_on_its_page in [false, true] {
        let world = World::new(&cave());
        let exe = lake().write(&world.games(), "lake").unwrap();
        let mut desk = world.at_the_installer();
        desk.press(Action::Move(Step::Down), 1);
        assert_eq!(desk.lit(), "DLC: 1 of 1");
        if is_on_its_page {
            desk.press(Action::Choose, 1);
        }
        fs::remove_file(&exe).unwrap();
        desk.window.session.ask(Ask::Scan);
        desk.until(|w| offered(w).is_some_and(|order| order.setups.len() == 1));
        assert_eq!((desk.labels(), desk.lit()), (vec!["Folder", DELETE, "Install"], "Folder"));
    }
}

// ---- with DLC

fn bats() -> FakeSetup {
    FakeSetup::gog("2", "Dark Cave: Bats").addon_of("1").file("data/bats", &[1; 3000]).in_slices(2000)
}

fn lake() -> FakeSetup {
    FakeSetup::gog("3", "Dark Cave: Lake").addon_of("1").file("data/lake", &[2; 3000])
}

/// One is for another build, so the user ticks it. All go in together, and with them their installers.
#[test]
fn a_game_is_installed_with_the_dlc_that_are_ticked() {
    let world = World::new(&cave());
    bats().write(&world.games().join("DLC"), "bats").unwrap();
    lake().build_id("5").write(&world.games(), "lake").unwrap();
    let trees = FakeSetup::gog("4", "Dark Cave: Trees").addon_of("1").build_id("5").file("data/trees", b"trees");
    trees.write(&world.games(), "trees").unwrap();
    world.set(|settings| settings.delete_installers = true);
    let mut desk = world.at_the_installer();
    assert_eq!(offered(&desk.window).unwrap().setups.len(), 2);
    desk.choose("DLC: 1 of 3");
    let ticks = |desk: &Desk| desk.window.sheet.rows.iter().filter_map(|row| row.mark.on()).collect::<Vec<_>>();
    assert_eq!((desk.labels(), ticks(&desk)), (vec!["Bats", "Lake", "Trees", "Back"], vec![true, false, false]));
    desk.choose("Lake");
    // The page stays, and so does the lamp.
    assert_eq!((ticks(&desk), desk.window.pages.last().unwrap().1), (vec![true, true, false], 1));
    // Looking through the folders again changes nothing about it.
    desk.window.session.ask(Ask::Scan);
    desk.until(|w| w.looking);
    desk.until(|w| !w.looking);
    assert_eq!(ticks(&desk), [true, true, false]);
    desk.window.act(Action::Back);
    desk.until(|w| offered(w).is_some_and(|order| order.setups.len() == 3));
    desk.choose("Install");
    desk.until_over();
    desk.says("Dark Cave is installed", "Installed with it: Bats, Lake.");
    desk.says("Dark Cave is installed", "All 5 files of the installer were deleted.");
    for (file, contents) in [("level", vec![7; 5000]), ("bats", vec![1; 3000]), ("lake", vec![2; 3000])] {
        assert_eq!(fs::read(world.place().join("data").join(file)).unwrap(), contents);
    }
    assert!(!world.place().join("data/trees").exists());
    let left: Vec<PathBuf> = world.picture().into_keys().filter(|path| !path.starts_with(world.place())).collect();
    // Only what was ticked is gone, and no folder.
    assert_eq!(left, [world.games().join("DLC"), world.games().join("trees.exe")]);
}

/// Its page would otherwise offer the game with a DLC that is not there any more.
#[test]
fn a_dlc_that_disappears_leaves_the_page() {
    let world = World::new(&cave());
    let before = world.picture();
    let exe = lake().write(&world.games(), "lake").unwrap();
    let mut desk = world.at_the_installer();
    fs::remove_file(&exe).unwrap();
    desk.choose("Install");
    desk.until_over();
    desk.says("That did not work", "The installer is no longer there: lake.exe. Nothing was installed.");
    world.assert_as_before(&before, "a DLC is gone");
    desk.choose("OK");
    desk.until(|w| offered(w).is_some());
    assert_eq!(offered(&desk.window).unwrap().setups.len(), 1);
    assert!(!desk.labels().iter().any(|label| label.starts_with("DLC")));
}

// ---- cancel

/// At each step at which it can be cancelled, and then once more in full.
#[test]
fn cancel_leaves_nothing_behind_and_does_not_stop_the_next_install() {
    let world = World::new(&cave());
    let before = world.picture();
    let mut desk = world.at_the_installer();
    for at in 0.. {
        desk.choose("Install");
        for _ in 0..at {
            desk.hear();
        }
        if desk.window.busy.as_ref().is_some_and(|wait| wait.can_stop) {
            desk.window.act(Action::Back);
            assert_eq!(desk.window.sheet.title, "Cancelling");
        }
        desk.until_over();
        // The worker is a step ahead, so at the last one it may be too late already.
        if desk.window.sheet.title == "Dark Cave is installed" {
            assert!(at > 10, "only {at} steps");
            break;
        }
        desk.says("Cancelled", "Nothing was installed.");
        assert!(!desk.window.sheet.text.contains("Cancelled"), "{:?}", desk.window.sheet);
        world.assert_as_before(&before, &format!("step {at}"));
        // Back to the installer, where it can be tried again.
        desk.choose("OK");
        desk.until(|w| offered(w).is_some());
        assert!(matches!(desk.page(), Some(Page::Installs(InstallsPage::Offer(_)))));
    }
    assert!(world.place().join("play.exe").is_file());
}

#[test]
fn cancel_that_comes_too_late_changes_nothing() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Putting the game in its place");
    // The button does nothing, and nothing would come of it if it did.
    desk.window.act(Action::Back);
    assert_eq!(desk.window.sheet.title, "Installing Dark Cave");
    desk.window.session.stop();
    desk.until_over();
    desk.says("Dark Cave is installed", "");
    assert!(world.place().join("play.exe").is_file());
}

/// What is pressed meanwhile is forgotten. Otherwise it would happen long after the user meant it.
#[test]
fn nothing_that_is_pressed_during_an_install_happens_later() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    let mut news = 0;
    while desk.window.busy.is_some() {
        let step = Action::Move(Step::Down);
        for action in [Action::Add, Action::Options, Action::Menu, Action::Choose, step, Action::Choose] {
            desk.window.act(action);
        }
        desk.window.choose(desk.window.sheet.rows.len().saturating_sub(1));
        desk.window.point_at_tile(0);
        desk.hear();
        news += 1;
    }
    assert!(news > 10);
    desk.says("Dark Cave is installed", "");
    let settings = world.settings();
    assert_eq!(settings.choices.len(), 1);
    // Whatever is still asked would be answered before this.
    desk.window.session.ask(Ask::Installs(InstallsAsk::Unsettled));
    let next = desk.news.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(matches!(&next, News::Installs(n) if matches!(**n, InstallsNews::Unsettled(_))), "{next:?}");
}

/// Something from before the install failed only now.
#[test]
fn a_message_during_an_install_waits_until_it_is_over() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Unpacking");
    desk.window.hear(News::Busy(None));
    desk.window.hear(News::Note {
        title: "Not kept".into(),
        text: "The settings could not be saved.".into(),
        ending: Ending::Badly,
    });
    desk.says("Installing Dark Cave", "Unpacking");
    desk.until_over();
    desk.says("Dark Cave is installed", "");
    desk.choose("Later");
    desk.says("Not kept", "The settings could not be saved.");
}

// ---- failures

#[test]
fn a_failure_is_said_in_full_and_can_be_tried_again() {
    let whole = FakeEntry::new("{app}/whole.dat", b"x").checksum([7; 20]);
    let world = World::new(&cave().entry(whole));
    let before = world.picture();
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_over();
    let text = "This installer is damaged at whole.dat. Copy it again. Nothing was installed.";
    desk.says("That did not work", text);
    assert_eq!(desk.window.sheet.text, text);
    world.assert_as_before(&before, "a failure");

    // The page behind it looks at the free space anew.
    desk.choose("OK");
    assert!(matches!(desk.page(), Some(Page::Installs(InstallsPage::Offer(_)))));
    let next = desk.news.recv_timeout(Duration::from_secs(20)).unwrap();
    assert!(matches!(&next, News::Installs(n) if matches!(**n, InstallsNews::Outlook(_, Ok(_)))), "{next:?}");
    desk.window.hear(next);

    // The user copies a better one.
    let old = offered(&desk.window).unwrap().clone();
    world.put(&cave());
    desk.window.session.ask(Ask::Scan);
    desk.until(|w| offered(w).is_some_and(|order| order.setups != old.setups));
    desk.choose("Install");
    desk.until_over();
    desk.says("Dark Cave is installed", "");
}

/// The page would offer the old file again and again if nobody looked.
#[test]
fn after_a_failure_the_page_shows_the_installer_as_it_is_now() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    fs::remove_file(world.games().join("setup-1.bin")).unwrap();
    desk.choose("Install");
    desk.until_over();
    desk.says("That did not work", "The installer is no longer there: setup-1.bin. Nothing was installed.");
    desk.choose("OK");
    desk.says(TITLE, "A part is missing: setup-1.bin. Copy it next to the installer.");
}

#[test]
fn a_second_window_at_work_is_named_as_the_reason() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    let lock = world.lock();
    desk.choose("Install");
    desk.until_over();
    desk.says("That did not work", "MachineCove is already installing or clearing up in another window.");
    drop(lock);
    desk.choose("OK");
    desk.until(|w| offered(w).is_some());
    desk.choose("Install");
    desk.until_over();
    desk.says("Dark Cave is installed", "");
}

// ---- when the window opens

#[test]
fn an_interrupted_install_is_cleared_up_before_the_list_is_there() {
    let world = World::new(&cave());
    let before = world.picture();
    world.put_record("working");
    write(world.work().join("data/half"), "half").unwrap();
    let desk = world.opened();
    desk.says("An unfinished install", "Installing Dark Cave was interrupted, so it is not installed.");
    world.assert_as_before(&before, "after opening");
    assert!(desk.window.entries.iter().any(|e| e.state == State::Installer));
}

#[test]
fn what_cannot_be_cleared_up_is_said_and_the_window_opens_all_the_same() {
    let world = World::new(&cave());
    world.put_record("working");
    // Not a folder, so not what MachineCove made.
    write(world.work(), "a stranger's").unwrap();
    let desk = world.opened();
    desk.says("An unfinished install", "something else has the name of the unfinished copy");
    assert!(world.work().is_file() && !desk.window.entries.is_empty());
}

#[test]
fn an_older_message_stays_below_a_newer_one() {
    let world = World::new(&cave());
    write(world.data().join("report.json"), r#"{ "worked": false, "text": "Steam did not close." }"#).unwrap();
    world.put_record("working");
    write(world.work().join("half"), "half").unwrap();
    let mut desk = world.opened();
    desk.says("An unfinished install", "Dark Cave");
    desk.choose("OK");
    desk.says("That did not work", "Steam did not close.");
    desk.choose("OK");
    assert!(desk.window.pages.is_empty());
}

#[test]
fn the_lamp_stays_on_its_row_when_something_to_decide_comes_to_the_top_of_the_menu() {
    let world = World::new(&cave());
    let mut desk = world.opened();
    desk.window.hear(News::Installs(Box::new(InstallsNews::Unsettled(vec![]))));
    desk.window.open(Page::Main);
    let lit = |desk: &Desk| desk.window.sheet.rows[desk.window.pages[0].1].label.clone();
    assert_eq!(lit(&desk), "Look for new games");
    let what = Case::Leftover(WorkCopy { place: world.work(), bytes: 5000 });
    let one = Unsettled { id: ID.into(), title: TITLE.into(), place: world.place(), what };
    desk.window.hear(News::Installs(Box::new(InstallsNews::Unsettled(vec![one]))));
    assert_eq!(desk.labels()[..2], ["An unfinished copy is left", "Look for new games"]);
    assert_eq!(lit(&desk), "Look for new games");
}

#[test]
fn a_choice_in_the_settings_comes_back_to_the_settings() {
    let world = World::new(&cave());
    let mut desk = world.opened();
    desk.window.open(Page::Main);
    desk.choose("Settings");
    desk.choose("Proton for new games");
    let first = desk.window.sheet.rows.iter().position(|row| matches!(row.act, Act::Save(..))).unwrap();
    desk.window.choose(first);
    assert_eq!(desk.page(), Some(&Page::Settings));
    desk.window.act(Action::Back);
    assert_eq!(desk.page(), Some(&Page::Main));
}

#[test]
fn nothing_is_cleared_up_while_another_window_is_at_work() {
    let world = World::new(&cave());
    // Halfway through getting its name, which looks as if it had been interrupted there.
    world.put_record("placing");
    write(world.place().join("play.exe"), FakeExe::gui().build()).unwrap();
    write(world.work().join("half"), "half").unwrap();
    let before = world.picture();
    let _lock = world.lock();
    let mut desk = world.opened();
    assert!(desk.window.pages.is_empty(), "there is nothing to say: {:?}", desk.window.pages);
    assert!(world.picture() == before && world.records() == 1);
    assert_eq!(desk.game(&world.place()).unwrap().about, "Installing");
    desk.window.act(Action::Menu);
    let mut is_answered = false;
    while !is_answered {
        let news = desk.news.recv_timeout(Duration::from_secs(20)).unwrap();
        is_answered = matches!(&news, News::Installs(_));
        desk.window.hear(news);
    }
    assert!(!desk.labels().iter().any(|label| label.contains("nterrupted")), "{:?}", desk.labels());
}

// ---- decisions

#[test]
fn a_decision_is_carried_out_and_the_list_follows() {
    let world = World::new(&cave());
    world.put_record("placing");
    write(world.place().join("play.exe"), FakeExe::gui().product(TITLE).build()).unwrap();
    write(world.work().join("half"), "half").unwrap();
    let mut desk = world.opened();
    let entry = desk.game(&world.place()).unwrap().clone();
    assert_eq!(entry.about, "Installing was interrupted");
    desk.window.open(installs::page_of(&entry));
    desk.choose("Keep the folder as it is");
    desk.until_over();
    // Not the next question, which would be under the finger of whoever presses twice.
    desk.says("Kept", "like any other game");
    let entry = desk.game(&world.place()).unwrap().clone();
    assert_ne!(entry.state, State::NotReady);
    desk.choose("OK");
    assert!(desk.window.pages.is_empty());

    desk.window.open(installs::page_of(&entry));
    desk.choose("An unfinished copy is left");
    desk.choose("Remove the unfinished copy");
    desk.until_over();
    desk.says("Removed", "The unfinished copy is gone.");
    assert!(!world.work().exists() && world.place().join("play.exe").is_file());
    desk.choose("OK");
    assert_eq!(desk.page(), Some(&Page::Game(entry.key)));
    assert!(!desk.labels().contains(&"An unfinished copy is left"));
}

#[test]
fn a_decision_that_fails_says_why() {
    let world = World::new(&cave());
    world.put_record("placing");
    write(world.place().join("play.exe"), "x").unwrap();
    let mut desk = world.opened();
    let entry = desk.game(&world.place()).unwrap().clone();
    desk.window.open(installs::page_of(&entry));
    // Somebody was faster.
    fs::remove_file(world.data().join(format!("installs/{ID}.json"))).unwrap();
    desk.choose("Keep the folder as it is");
    desk.until_over();
    desk.says("That did not work", "There is nothing to decide about this install.");
    desk.choose("OK");
    assert!(desk.window.pages.is_empty(), "its page is gone, because nothing is open any more");
}

// ---- closing the window

#[test]
fn closing_during_an_install_asks_once_and_then_clears_up() {
    let world = World::new(&cave());
    let before = world.picture();
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Unpacking\nFile 2");
    assert!(!desk.window.may_close());
    desk.says("Stop installing?", "Dark Cave is still being installed.");
    // It goes on meanwhile, and does not draw over the question.
    desk.until_step("Unpacking\nFile 3");
    desk.says("Stop installing?", "");
    desk.choose("Keep installing");
    desk.says("Installing Dark Cave", "Unpacking\nFile 3");

    assert!(!desk.window.may_close());
    desk.choose("Cancel and close");
    assert_eq!(desk.window.sheet.title, "Cancelling");
    assert!(!desk.window.may_close() && !desk.window.is_over, "it is not cleared up yet");
    desk.until(|w| w.is_over);
    world.assert_as_before(&before, "closed");
    assert!(desk.window.may_close());
}

#[test]
fn closing_twice_is_a_yes() {
    let world = World::new(&cave());
    let before = world.picture();
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Unpacking");
    assert!(!desk.window.may_close() && !desk.window.may_close());
    desk.until(|w| w.is_over);
    world.assert_as_before(&before, "closed");
}

#[test]
fn a_game_that_is_done_before_the_window_closes_stays_and_is_ticked() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Putting the game in its place");
    assert!(!desk.window.may_close());
    desk.choose("Cancel and close");
    desk.until(|w| w.is_over);
    assert!(world.place().join("play.exe").is_file());
    assert_eq!(world.settings().choices[&world.place()].include, Some(true));
}

#[test]
fn a_question_that_nobody_answered_goes_with_the_install() {
    let world = World::new(&cave());
    let mut desk = world.at_the_installer();
    desk.choose("Install");
    desk.until_step("Writing");
    assert!(!desk.window.may_close());
    // The menu button leads back to the install, not to the list.
    desk.window.act(Action::Menu);
    desk.says("Installing Dark Cave", "Writing");
    assert!(matches!(desk.page(), Some(Page::Installs(InstallsPage::Offer(_)))), "for after a Cancel");
    assert!(!desk.window.may_close());
    desk.until_over();
    assert_eq!(desk.window.pages.len(), 1);
    desk.says("Dark Cave is installed", "");
    assert!(desk.window.may_close(), "there is nothing to ask any more");
}

// ---- the worker alone

/// One of each kind, right and wrong. Every one is answered, and none starts what closes Steam.
#[test]
fn every_ask_has_an_answer_and_none_leaves_gaming_mode() {
    let world = World::new(&cave());
    let order = offered(&world.at_the_installer().window).unwrap().clone();
    let gone = Order { root: "/nowhere".into(), ..order.clone() };
    let done = Done { place: world.place(), title: TITLE.into(), exe: None, deleted: vec![], kept: vec![] };
    let end = InstallsAsk::End(installs::Finished::new(done, &order));
    let (send, news) = sync_channel(0);
    let session = Session::with(world.core(), move |news| drop(send.send(news)));
    let decide = |decision| InstallsAsk::Decide("none".into(), decision);
    for ask in [
        InstallsAsk::Fits(Box::new(Together {
            game: order.setups[0].clone(),
            addons: order.setups.clone(),
            wants: order.wants.clone(),
        })),
        InstallsAsk::Outlook(order.clone()),
        InstallsAsk::Outlook(gone.clone()),
        InstallsAsk::Unsettled,
        InstallsAsk::Install(gone),
        InstallsAsk::Install(order.clone()),
        InstallsAsk::Install(order),
        end,
        decide(Decision::KeepFolder),
        decide(Decision::RemoveCopy),
        decide(Decision::DeleteInstaller),
        decide(Decision::KeepInstaller),
    ] {
        session.ask(Ask::Installs(ask.clone()));
        loop {
            match news.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|_| panic!("no answer to {ask:?}")) {
                // The menu's rows go along with a new list.
                News::Installs(also)
                    if matches!(*also, InstallsNews::Unsettled(_)) && !matches!(ask, InstallsAsk::Unsettled) => {}
                News::Installs(answer) => {
                    let fits = match &ask {
                        InstallsAsk::Fits(all) => {
                            matches!(&*answer, InstallsNews::Fits(a, f) if a == all && f.len() == 1)
                        }
                        InstallsAsk::Outlook(order) => matches!(&*answer, InstallsNews::Outlook(o, _) if o == order),
                        InstallsAsk::Unsettled => matches!(*answer, InstallsNews::Unsettled(_)),
                        InstallsAsk::End(_) => matches!(*answer, InstallsNews::End(_)),
                        InstallsAsk::Install(_) => {
                            matches!(*answer, InstallsNews::Installed(_) | InstallsNews::Over { .. })
                        }
                        InstallsAsk::Decide(..) => matches!(*answer, InstallsNews::Over { worked: false, .. }),
                    };
                    assert!(fits, "{ask:?}: {answer:?}");
                    break;
                }
                News::Leave | News::Busy(_) | News::Note { .. } => panic!("{ask:?}"),
                _ => {}
            }
        }
    }
    drop(session);
    // An errand would have left this.
    assert!(!world.data().join("report.json").exists());
}
