//! GOG's installers in the list of games: which are found, how they relate to each other, and that none is ever added.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::detect::Verdict;
use machinecove_engine::installs::WORK_FOLDER;
use machinecove_engine::installs::read::{Refusal, Setup};
use machinecove_engine::library::Library;
use machinecove_engine::offer::Offer;
use machinecove_engine::plan::{Change, Choice, Options, Plan, Status, TakeOver, plan};
use machinecove_engine::scan::{Found, ScanOptions, ScanResult, scan};
use machinecove_engine::steam::Steam;
use machinecove_testkit::setup::{FakeSetup, When};
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, ForeignShortcut, RECENT_USER, gog_notes, write};
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::Duration;
use tempfile::TempDir;

const CAVE: &str = "1000000001";
const BATS: &str = "1000000002";
const LAKE: &str = "1000000003";
/// The build in [`gog_notes`].
const BUILD: &str = "77";

fn cave() -> FakeSetup {
    FakeSetup::gog(CAVE, "Dark Cave\u{ae}").version("1.4").build_id(BUILD).file("play.exe", b"program")
}

fn bats() -> FakeSetup {
    FakeSetup::gog(BATS, "Dark Cave: Bats").addon_of(CAVE).build_id(BUILD).file("bats.dat", b"bats")
}

fn lake() -> FakeSetup {
    FakeSetup::gog(LAKE, "Deep Lake").file("play.exe", b"program")
}

struct World {
    dir: TempDir,
    options: ScanOptions,
}

impl World {
    fn new() -> Self {
        let world = Self {
            dir: tempfile::tempdir().unwrap(),
            options: ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() },
        };
        fs::create_dir(world.root()).unwrap();
        world
    }

    fn root(&self) -> PathBuf {
        self.dir.path().join("Games")
    }

    fn put(&self, setup: &FakeSetup, folder: &str, stem: &str) -> PathBuf {
        let folder = self.root().join(folder);
        fs::create_dir_all(&folder).unwrap();
        setup.write(&folder, stem).unwrap()
    }

    fn game(&self, folder: &str) -> PathBuf {
        let exe = self.root().join(folder).join("play.exe");
        write(&exe, FakeExe::gui().product(folder.rsplit("/").next().unwrap()).build()).unwrap();
        exe
    }

    /// A game that was installed from GOG.
    fn installed(&self, folder: &str, name: &str, id: &str, root: &str) -> PathBuf {
        self.game(folder);
        let place = self.root().join(folder);
        write(place.join(format!("goggame-{id}.info")), gog_notes(name, id, root, None)).unwrap();
        place
    }

    fn scan(&self) -> ScanResult {
        scan(&[self.root()], &self.options).remove(0)
    }

    /// Waits until nothing here counts as still being copied. With these options, what is put here next does.
    fn settled(&self) -> ScanOptions {
        std::thread::sleep(Duration::from_millis(3100));
        ScanOptions { settle: Duration::from_secs(3), ..ScanOptions::default() }
    }

    #[track_caller]
    fn only(&self) -> Found {
        let mut games = self.scan().games;
        assert_eq!(games.len(), 1, "{games:#?}");
        games.remove(0)
    }
}

#[track_caller]
fn ready(found: &Found) -> (&Setup, Vec<&str>) {
    let Some(Offer::Ready { setup, addons, .. }) = &found.installer else { panic!("{found:#?}") };
    (setup, addons.iter().map(|a| a.id.as_str()).collect())
}

#[track_caller]
fn refusal(found: &Found) -> &Refusal {
    let Some(Offer::No(refusal)) = &found.installer else { panic!("{found:#?}") };
    refusal
}

fn titles(games: &[Found]) -> Vec<&str> {
    games.iter().map(|g| g.title.text.as_str()).collect()
}

// ---- where installers are found

#[test]
fn a_loose_installer_is_offered() {
    let w = World::new();
    let exe = w.put(&cave(), "", "setup_dark_cave_1.4_(92078)");
    let found = w.only();
    assert_eq!((found.title.text.as_str(), &found.place), ("Dark Cave", &exe));
    assert_eq!(found.detection.verdict, Verdict::NeedsInstalling);
    // It is no program that Steam could start, and no installed game.
    assert_eq!((found.exe.as_ref(), found.programs.len(), found.gog.len()), (None, 0, 0));
    let (setup, addons) = ready(&found);
    assert_eq!((setup.id.as_str(), &setup.exe, addons.len()), (CAVE, &exe, 0));
    assert_eq!(found.installer.unwrap().to_string(), "Ready to install, version 1.4");
}

#[test]
fn every_installer_in_a_folder_is_offered_by_itself() {
    let w = World::new();
    let first = w.put(&cave(), "From GOG", "setup_cave");
    let second = w.put(&lake().in_slices(200), "From GOG/Lake", "setup_lake");
    write(w.root().join("Leftover/setup_x-1.bin"), "a part alone").unwrap();
    let result = w.scan();
    let offered: Vec<_> = result.games.iter().filter(|g| g.installer.is_some()).collect();
    assert_eq!(offered.iter().map(|g| &g.place).collect::<Vec<_>>(), [&first, &second]);
    assert_eq!(result.games.len(), 3, "the folder with only a part is no game, as before: {:#?}", result.games);
}

#[test]
fn what_is_not_from_gog_is_shown_as_before() {
    let w = World::new();
    let other = cave().publisher("Somebody Else");
    let loose = w.put(&other, "", "setup_other");
    w.put(&other, "One", "setup_other");
    w.put(&FakeSetup::gog(CAVE, "Galaxy").app_id("{GUID}").file("a", b"a"), "Two", "setup_galaxy");
    write(w.root().join("Three/setup.exe"), FakeExe::gui().build()).unwrap();
    let games = w.scan().games;
    let places: Vec<_> = games.iter().map(|g| g.place.clone()).collect();
    for place in [loose, w.root().join("One"), w.root().join("Two"), w.root().join("Three")] {
        assert!(places.contains(&place), "{places:?}");
    }
    for game in &games {
        assert_eq!((&game.detection.verdict, &game.installer), (&Verdict::NeedsInstalling, &None));
        assert_eq!(game.programs.len(), 1);
    }
}

#[test]
fn a_folder_with_other_installers_too_keeps_its_own_tile() {
    let w = World::new();
    let exe = w.put(&cave(), "Mixed", "setup_cave");
    write(w.root().join("Mixed/tools/setup.exe"), FakeExe::gui().build()).unwrap();
    let games = w.scan().games;
    assert_eq!(titles(&games), ["Dark Cave", "Mixed"]);
    assert_eq!(games[0].place, exe);
    assert_eq!((&games[1].detection.verdict, &games[1].installer), (&Verdict::NeedsInstalling, &None));
    assert_eq!(games[1].programs, [w.root().join("Mixed/tools/setup.exe")]);
    // Something that never counts as a game's installer is no reason for a second tile.
    fs::remove_file(w.root().join("Mixed/tools/setup.exe")).unwrap();
    write(w.root().join("Mixed/redist/vcredist_x64.exe"), FakeExe::gui().build()).unwrap();
    assert_eq!(w.only().place, exe);
}

#[test]
fn an_installer_in_a_games_folder_does_not_hide_the_game() {
    let w = World::new();
    let game = w.game("Dark Cave");
    write(w.root().join("Dark Cave/redist/deep/setup.exe"), FakeExe::gui().build()).unwrap();
    let before = w.only();
    w.put(&cave(), "Dark Cave", "setup_cave");
    w.put(&lake(), "Dark Cave/redist/deep", "setup_lake");
    let found = w.only();
    assert_eq!((found.exe.as_ref(), &found.installer), (Some(&game), &None));
    assert_eq!((found.place, found.title, found.detection.verdict), (before.place, before.title, Verdict::Sure));
}

#[test]
fn installers_among_a_folder_of_games_are_offered() {
    let w = World::new();
    for name in ["Red Blocks", "Blue Blocks"] {
        w.game(&format!("Puzzles/{name}"));
    }
    let exe = w.put(&lake(), "Puzzles/Lake", "setup_lake");
    let games = w.scan().games;
    assert_eq!(titles(&games), ["Blue Blocks", "Deep Lake", "Red Blocks"]);
    assert_eq!(ready(&games[1]).0.exe, exe);
}

#[test]
fn an_unfinished_install_is_passed_over_at_every_depth() {
    let w = World::new();
    w.game("Moon Quest");
    let before = w.only();
    let unfinished = format!("{WORK_FOLDER}7f");
    for folder in ["", "Moon Quest", "Moon Quest/data/more"] {
        write(w.root().join(folder).join(&unfinished).join("Another.exe"), FakeExe::gui().build()).unwrap();
        w.put(&cave(), Path::new(folder).join(&unfinished).to_str().unwrap(), "setup_cave");
        write(w.root().join(folder).join(&unfinished).join("a.filepart"), "x").unwrap();
    }
    let after = w.only();
    assert_eq!((after.detection, after.programs), (before.detection, before.programs));
    fs::create_dir(w.root().join("Empty")).unwrap();
    w.put(&cave(), &format!("Empty/{unfinished}"), "setup_cave");
    assert_eq!(w.scan().games[0].detection.verdict, Verdict::NoProgram);
}

// ---- why not

#[test]
fn an_installer_that_cannot_be_used_says_why() {
    let w = World::new();
    let exe = w.put(&cave().in_slices(200), "", "setup_cave");
    fs::remove_file(w.root().join("setup_cave-2.bin")).unwrap();
    let found = w.only();
    assert_eq!((found.title.text.as_str(), &found.place), ("Dark Cave", &exe));
    assert_eq!(found.detection.verdict, Verdict::NeedsInstalling);
    assert_eq!(refusal(&found), &Refusal::PartMissing("setup_cave-2.bin".into()));
    let text = "A part is missing: setup_cave-2.bin. Copy it next to the installer.";
    assert_eq!(found.installer.unwrap().to_string(), text);

    fs::write(w.root().join("setup_cave-2.bin"), "nonsense").unwrap();
    assert_eq!(refusal(&w.only()), &Refusal::Damaged("setup_cave-2.bin".into()));
    fs::write(w.root().join("setup_cave-1.bin"), b"Rar!\x1a\x07\x00").unwrap();
    assert_eq!(refusal(&w.only()), &Refusal::RarParts);

    fs::remove_file(&exe).unwrap();
    w.put(&cave().needs_password(), "", "setup_cave");
    assert_eq!(refusal(&w.only()), &Refusal::Unreadable("it needs a password".into()));
}

#[test]
fn an_installer_that_is_still_arriving_is_copying() {
    for folder in ["", "From GOG"] {
        let w = World::new();
        let exe = w.put(&cave().in_slices(200), folder, "setup_cave");
        let part = exe.with_file_name("setup_cave-2.bin");
        std::thread::sleep(Duration::from_millis(1100));
        let short = ScanOptions { settle: Duration::from_secs(1), ..ScanOptions::default() };
        let look = || scan(&[w.root()], &short).remove(0).games.remove(0);
        ready(&look());
        // Only a part changes. Then the window has to look again by itself, as for a game.
        File::options().append(true).open(&part).unwrap().set_modified(std::time::SystemTime::UNIX_EPOCH).unwrap();
        let found = look();
        assert_eq!((&found.place, refusal(&found)), (&exe, &Refusal::Copying));
        assert_eq!(found.detection.verdict, Verdict::StillCopying("setup_cave.exe".into()));
        std::thread::sleep(Duration::from_millis(1100));
        ready(&look());
    }
}

// ---- how they relate

#[test]
fn an_installer_whose_game_is_there_has_no_tile() {
    let w = World::new();
    let exe = w.put(&cave(), "Setups", "setup_cave");
    let place = w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    let result = w.scan();
    assert_eq!(titles(&result.games), ["Dark Cave"]);
    assert_eq!((&result.games[0].place, &result.games[0].installer), (&place, &None));
    let [aside] = &result.asides[..] else { panic!("{:?}", result.asides) };
    assert_eq!((aside.title.as_str(), &aside.place), ("Dark Cave", &exe));
    assert_eq!(aside.text, format!("is installed already in {}", place.display()));

    // Also in another games folder, whichever comes first.
    let other = w.dir.path().join("Other");
    fs::create_dir(&other).unwrap();
    fs::rename(&place, other.join("My Cave")).unwrap();
    for roots in [[other.clone(), w.root()], [w.root(), other]] {
        let results = scan(&roots, &w.options);
        assert_eq!(results.iter().map(|r| r.games.len()).sum::<usize>(), 1);
        assert_eq!(results.iter().find(|r| r.root == w.root()).unwrap().asides.len(), 1);
    }
}

#[test]
fn another_version_of_a_game_that_is_there_says_so() {
    let w = World::new();
    w.put(&cave().build_id("78"), "Setups", "setup_new");
    let place = w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    let games = w.scan().games;
    let offer = games.iter().find_map(|g| g.installer.as_ref()).unwrap();
    assert!(matches!(offer, Offer::Update { installed, setup, .. } if *installed == place && setup.id == CAVE));
    assert_eq!(offer.to_string(), "Another version of Dark Cave is installed");
    // One of the installers is for the version that is there.
    w.put(&cave(), "Setups", "setup_old");
    let result = w.scan();
    assert_eq!((result.games.len(), result.asides.len()), (2, 1));
}

#[test]
fn without_builds_on_both_sides_the_game_counts_as_the_same() {
    let w = World::new();
    w.put(&cave().build_id(""), "Setups", "setup_cave");
    let place = w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    let has_build = w.scan();
    assert_eq!((has_build.games.len(), has_build.asides.len()), (2, 0), "only one side has one");
    let notes = gog_notes("Dark Cave", CAVE, CAVE, None).replace(r#""buildId": "77","#, "");
    write(place.join(format!("goggame-{CAVE}.info")), notes).unwrap();
    let neither = w.scan();
    assert_eq!((neither.games.len(), neither.asides.len()), (1, 1));
}

#[test]
fn a_folder_with_notes_but_only_an_installer_is_not_the_installed_game() {
    let w = World::new();
    w.put(&cave(), "Cave", "setup_cave");
    write(w.root().join(format!("Cave/goggame-{CAVE}.info")), gog_notes("Dark Cave", CAVE, CAVE, None)).unwrap();
    ready(&w.only());
}

#[test]
fn a_dlc_goes_with_every_installer_of_its_game() {
    let w = World::new();
    w.put(&bats(), "Extras", "setup_bats");
    w.put(&cave(), "", "setup_cave_old");
    w.put(&cave().version("1.5").build_id("78"), "", "setup_cave_new");
    w.put(&lake(), "", "setup_lake");
    let games = w.scan().games;
    assert_eq!(titles(&games), ["Dark Cave", "Dark Cave", "Deep Lake"]);
    let mut versions = Vec::new();
    for game in &games[..2] {
        let (setup, addons) = ready(game);
        assert_eq!(addons, [BATS]);
        versions.push(setup.version.clone());
    }
    versions.sort();
    assert_eq!(versions, ["1.4", "1.5"]);
    assert_eq!(ready(&games[2]).1.len(), 0);

    // From another games folder too. One that is found twice, because the folders overlap, counts once.
    let results = scan(&[w.root().join("Extras"), w.root()], &w.options);
    assert_eq!(results[0].games.len(), 0);
    assert_eq!(ready(&results[1].games[0]).1, [BATS]);
}

#[test]
fn a_dlc_alone_says_what_it_belongs_to() {
    let w = World::new();
    w.put(&bats(), "", "setup_bats");
    let found = w.only();
    assert!(matches!(&found.installer, Some(Offer::AddonAlone { game: None, .. })));
    let text = found.installer.unwrap().to_string();
    assert_eq!(text, "This adds to another game. MachineCove cannot do that yet");

    // The game is there, so its installer has no tile that could offer the DLC.
    w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    w.put(&cave(), "", "setup_cave");
    let result = w.scan();
    let offer = result.games.iter().find_map(|g| g.installer.as_ref()).unwrap();
    assert_eq!(offer.to_string(), "This adds to Dark Cave. MachineCove cannot do that yet");
    assert_eq!((result.games.len(), result.asides.len()), (2, 1));

    // It went in together with the game.
    w.installed("My Cave", "Dark Cave: Bats", BATS, CAVE);
    let result = w.scan();
    assert_eq!((result.games.len(), result.asides.len()), (1, 2), "{:#?}", result.games);
}

/// Its notes can be read, so the game it belongs to is known. Everything else about it is not understood.
/// Names of installers that are not ready and may bring DLC for this game.
#[track_caller]
fn coming(games: &[Found]) -> Vec<&str> {
    let is_game = |found: &&Found| matches!(&found.installer, Some(Offer::Ready { setup, .. }) if setup.id == CAVE);
    let Some(Offer::Ready { coming, .. }) = games.iter().find(is_game).and_then(|f| f.installer.as_ref()) else {
        panic!("{games:#?}")
    };
    coming.iter().map(String::as_str).collect()
}

/// DLC cannot be added to a game that is installed, so the user has to know about those that are not ready.
#[test]
fn a_ready_game_names_the_installers_that_are_not() {
    let w = World::new();
    w.put(&cave(), "", "setup_cave");
    let settling = w.settled();
    assert!(coming(&w.scan().games).is_empty());
    // One is loose, and one is in a folder of its own.
    w.put(&lake(), "", "setup_lake");
    let exe = w.put(&bats().in_slices(200), "Extras", "setup_bats");
    let games = scan(&[w.root()], &settling).remove(0).games;
    assert_eq!(coming(&games), ["Dark Cave: Bats", "Deep Lake"]);
    // Its tile has the same name, not that of the file.
    assert_eq!(titles(&games), ["Dark Cave", "Deep Lake", "Extras"]);
    // Folders that overlap show it once.
    let results = scan(&[w.root(), w.root().join("Extras")], &settling);
    assert_eq!(coming(&results[0].games), ["Dark Cave: Bats", "Deep Lake"]);

    // Everything is there, but for a part.
    fs::remove_file(exe.with_file_name("setup_bats-1.bin")).unwrap();
    assert_eq!(coming(&w.scan().games), ["Dark Cave: Bats"]);
    // One that will never be ready is nothing to wait for.
    fs::remove_dir_all(w.root().join("Extras")).unwrap();
    w.put(&bats().needs_password(), "", "setup_bats");
    assert!(coming(&w.scan().games).is_empty());
}

#[test]
fn a_dlc_waits_for_the_installer_of_its_game() {
    let words = "This is DLC. It goes in together with its game, once that game's installer is ready";
    let text = |w: &World, options: &ScanOptions| {
        let games = scan(&[w.root()], options).remove(0).games;
        let bats = games.iter().find(|g| g.title.text == "Dark Cave: Bats").unwrap_or_else(|| panic!("{games:#?}"));
        bats.installer.as_ref().unwrap().to_string()
    };
    // The game lacks a part.
    let w = World::new();
    w.put(&bats(), "", "setup_bats");
    let exe = w.put(&cave().in_slices(200), "", "setup_cave");
    fs::remove_file(exe.with_file_name("setup_cave-1.bin")).unwrap();
    assert_eq!(text(&w, &w.options), words);
    // Something is still being copied. It could be the game.
    fs::remove_file(&exe).unwrap();
    let alone = "This adds to another game. MachineCove cannot do that yet";
    assert_eq!(text(&w, &w.options), alone);
    let options = w.settled();
    w.put(&lake(), "Lake", "setup_lake");
    assert_eq!(text(&w, &options), words);
    // Nothing helps if the game is installed.
    w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    assert_eq!(text(&w, &options), "This adds to Dark Cave. MachineCove cannot do that yet");
}

#[test]
fn a_dlc_that_cannot_be_read_is_named_by_its_game() {
    let w = World::new();
    let odd = bats().file_when("odd", b"odd", &When::check("SomethingNew('x')"));
    let exe = w.put(&odd, "Extras", "setup_bats");
    let is_alone = |found: &Found| matches!(refusal(found), Refusal::Unreadable(why) if why.contains("SomethingNew"));
    assert!(is_alone(&w.only()), "without its game it has a tile");

    w.put(&cave(), "", "setup_cave");
    w.put(&cave().version("1.5").build_id("78"), "", "setup_cave_new");
    w.put(&lake(), "", "setup_lake");
    let games = w.scan().games;
    assert_eq!(titles(&games), ["Dark Cave", "Dark Cave", "Deep Lake"]);
    for (game, count) in games.iter().zip([1, 1, 0]) {
        let Some(Offer::Ready { addons, unusable, .. }) = &game.installer else { panic!("{game:#?}") };
        assert_eq!((addons.len(), unusable.len()), (0, count));
        for one in unusable {
            assert_eq!((&one.exe, one.title.as_str()), (&exe, "Dark Cave: Bats"));
            assert!(matches!(&one.refusal, Refusal::Unreadable(why) if why.contains("SomethingNew")));
        }
    }

    // A page about another version offers nothing, so there it keeps its tile.
    fs::remove_file(w.root().join("setup_cave.exe")).unwrap();
    w.installed("My Cave", "Dark Cave", CAVE, CAVE);
    assert_eq!(w.scan().games.iter().filter(|found| matches!(found.installer, Some(Offer::No(_)))).count(), 1);
}

// ---- once per installer

/// Makes the installer unreadable, and leaves everything that tells a changed file.
fn ruin(exe: &Path) {
    let time = fs::metadata(exe).unwrap().modified().unwrap();
    let mut bytes = fs::read(exe).unwrap();
    let header = bytes.windows(10).position(|w| w == b"Inno Setup").unwrap();
    bytes[header..].fill(0);
    fs::write(exe, bytes).unwrap();
    File::options().write(true).open(exe).unwrap().set_modified(time).unwrap();
}

#[test]
fn a_second_scan_reads_no_installer_again() {
    let w = World::new();
    let all = [w.put(&cave(), "", "setup_cave"), w.put(&bats(), "DLC", "setup_bats"), w.put(&lake(), "", "setup_lake")];
    let before = w.scan();
    all.iter().for_each(|exe| ruin(exe));
    let after = w.scan();
    let offers = |r: &ScanResult| r.games.iter().map(|g| g.installer.clone()).collect::<Vec<_>>();
    assert_eq!((after.games.len(), offers(&after)), (2, offers(&before)));
    // The memory is what made the difference.
    let fresh = ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() };
    assert!(scan(&[w.root()], &fresh)[0].games.iter().all(|g| !matches!(g.installer, Some(Offer::Ready { .. }))));
}

#[test]
fn only_files_that_name_gog_themselves_are_asked() {
    let w = World::new();
    let exe = w.put(&cave(), "Many", "setup_cave");
    // Its header still says GOG.com, but its version details do not.
    let utf16 = |text: &str| text.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    let mut bytes = fs::read(&exe).unwrap();
    let at = bytes.windows(14).position(|w| w == utf16("GOG.com")).unwrap();
    bytes[at..at + 14].copy_from_slice(&utf16("Another"));
    fs::write(&exe, bytes).unwrap();
    assert_eq!((&w.only().installer, w.options.installers.count()), (&None, 0));
}

// ---- never in Steam

struct Desk {
    w: World,
    fake: FakeSteam,
    library: Library,
}

impl Desk {
    fn new() -> Self {
        let w = World::new();
        w.game("Moon Quest");
        let fake = FakeSteam::create(&w.dir.path().join("Steam")).unwrap();
        Self { w, fake, library: Library::default() }
    }

    fn plan(&self, scans: &[ScanResult], options: &Options) -> Plan {
        plan(&Steam::open(&self.fake.root).unwrap(), RECENT_USER, &self.library, scans, options).unwrap()
    }

    fn by_hand(&self, exe: &Path) {
        let exe = format!("\"{}\"", exe.display());
        let entry = ForeignShortcut { app_id: 0x9999_0001, name: "Setup".into(), exe, ..Default::default() };
        fs::write(self.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&[entry])).unwrap();
    }
}

/// Everything a user could have chosen that adds a game.
fn eager(places: &[&Path], exe: &Path) -> Options {
    let choice = Choice {
        title: Some("Chosen".into()),
        exe: Some(exe.into()),
        launch: Some("-x".into()),
        include: Some(true),
        ..Choice::default()
    };
    Options {
        take_over: TakeOver::All,
        include_uncertain: true,
        add_back: true,
        remove_missing: true,
        choices: places.iter().map(|place| (place.to_path_buf(), choice.clone())).collect(),
        ..Options::default()
    }
}

#[test]
fn an_installer_is_never_added_whatever_was_chosen() {
    let desk = Desk::new();
    let without = desk.plan(&[desk.w.scan()], &Options::default());
    assert!(matches!(&without.changes[..], [Change::Add { title, .. }] if title == "Moon Quest"));

    let exe = desk.w.put(&cave(), "", "setup_cave");
    let missing = desk.w.put(&lake().in_slices(200), "Lake", "setup_lake");
    fs::remove_file(missing.with_file_name("setup_lake-1.bin")).unwrap();
    let addon = desk.w.put(&FakeSetup::gog("9", "Alone").addon_of("8").file("a", b"a"), "", "setup_alone");
    desk.by_hand(&exe);
    let options = eager(&[&exe, &missing, &addon], &exe);
    let plan = desk.plan(&[desk.w.scan()], &options);
    assert_eq!(plan.changes, without.changes);
    assert_eq!(plan.fingerprint(), without.fingerprint());
    assert_eq!(plan.library.games.len(), 1);
    let installers: Vec<_> = plan.games.iter().filter(|g| matches!(g.status, Status::Installer(_))).collect();
    let titles: Vec<_> = installers.iter().map(|g| g.title.as_str()).collect();
    assert_eq!(titles, ["Alone", "Dark Cave", "Deep Lake"], "under their own names");
    assert!(installers.iter().all(|g| !g.included && g.exe.is_none() && g.programs.is_empty()));
    assert!(plan.notes.iter().any(|n| n.title == "Dark Cave" && n.text == "Ready to install, version 1.4"));
}

/// In the window it is an installer like the others, with the reason why it cannot be unpacked. A folder may hold several
/// of them, also beside one from GOG.
#[test]
fn what_is_not_from_gog_says_so_in_the_list() {
    let desk = Desk::new();
    let other = cave().publisher("Somebody Else");
    let loose = desk.w.put(&other, "", "setup_other");
    for stem in ["setup_one", "setup_two"] {
        desk.w.put(&other, "Two", stem);
    }
    desk.w.put(&cave(), "Mixed", "setup_cave");
    write(desk.w.root().join("Mixed/tools/setup.exe"), FakeExe::gui().build()).unwrap();
    let plan = desk.plan(&[desk.w.scan()], &Options::default());
    for place in [loose, desk.w.root().join("Two"), desk.w.root().join("Mixed")] {
        let listed = plan.games.iter().find(|g| g.place == place).unwrap();
        assert_eq!(listed.status, Status::Installer(Box::new(Offer::No(Refusal::NotGog))), "{}", place.display());
        assert!(!listed.included);
        let words = "needs installing, and is not from GOG";
        assert!(plan.notes.iter().any(|n| n.title == listed.title && n.text == words), "{:?}", plan.notes);
    }
}

#[test]
fn an_installer_added_by_hand_is_not_taken_over_while_it_is_copied() {
    for folder in ["", "Cave"] {
        let desk = Desk::new();
        let exe = desk.w.put(&cave(), folder, "setup_cave");
        desk.by_hand(&exe);
        let scans = scan(&[desk.w.root()], &ScanOptions::default());
        assert!(scans[0].games.iter().all(|g| matches!(g.detection.verdict, Verdict::StillCopying(_))));
        let plan = desk.plan(&scans, &eager(&[&exe, exe.parent().unwrap()], &exe));
        assert_eq!(plan.changes, []);
        assert!(plan.games.iter().all(|g| matches!(&g.status, Status::NotReady(why) if why == "Still copying")));
    }
}

#[test]
fn an_installer_that_an_older_version_added_is_left_alone() {
    let mut desk = Desk::new();
    // As a program of nobody's, it could be added.
    let exe = desk.w.root().join("setup_cave.exe");
    write(&exe, FakeExe::gui().build()).unwrap();
    let plan = desk.plan(&[desk.w.scan()], &eager(&[&exe], &exe));
    assert_eq!(plan.changes.len(), 2);
    fs::write(desk.fake.shortcuts(RECENT_USER), &plan.shortcuts.after).unwrap();
    fs::write(desk.fake.config(), &plan.config.after).unwrap();
    desk.library = plan.library;

    desk.w.put(&cave(), "", "setup_cave");
    let mut options = eager(&[&exe], &exe);
    options.choices.get_mut(&exe).unwrap().include = Some(false);
    let plan = desk.plan(&[desk.w.scan()], &options);
    assert_eq!((plan.changes, plan.library), (vec![], desk.library.clone()));
    assert!(matches!(plan.games[0].status, Status::Installer(_)));
}

#[test]
fn an_installer_can_be_left_out_by_name() {
    let desk = Desk::new();
    desk.w.put(&cave(), "", "setup_cave");
    for name in ["dark cave", "setup_cave.exe"] {
        let options = Options { exclude: vec![name.into()], ..Options::default() };
        let plan = desk.plan(&[desk.w.scan()], &options);
        assert_eq!(plan.games.len(), 1);
        assert!(plan.notes.iter().any(|n| n.text == "left out, as you asked"), "{:?}", plan.notes);
    }
}

#[test]
fn window_and_errand_see_the_same_plan() {
    let desk = Desk::new();
    desk.w.put(&cave().in_slices(200), "Setups", "setup_cave");
    desk.w.put(&bats(), "Setups", "setup_bats");
    let data = desk.w.dir.path().join("data");
    // The window has read the installers before. The errand is a program of its own.
    let settle = Duration::ZERO;
    let window = ScanOptions { settle, ..ScanOptions::usual(&data) };
    scan(&[desk.w.root()], &window);
    let errand = ScanOptions { settle, ..ScanOptions::usual(&data) };
    let [seen, now] = [window, errand].map(|options| desk.plan(&scan(&[desk.w.root()], &options), &Options::default()));
    assert_eq!((seen.fingerprint(), &seen.games, &seen.notes), (now.fingerprint(), &now.games, &now.notes));
    assert_eq!(seen.changes.len(), 1);
    assert_eq!(ScanOptions::usual(&data).settle, Duration::from_secs(60));
}
