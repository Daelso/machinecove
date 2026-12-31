//! What is known about a GOG installer before anything of it is unpacked.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::gog::Bits::{B32, B64};
use machinecove_core::gog::{Bits, Wants};
use machinecove_engine::installs::read::{Concern, Memory, Refusal, Setup, Stored, read};
use machinecove_testkit::FakeExe;
use machinecove_testkit::setup::{CURRENT_USER, FakeEntry, FakeSetup, LOCAL_MACHINE, When};
use md5::{Digest, Md5};
use proptest::prelude::*;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};
use tempfile::TempDir;

const ID: &str = "1234567890";

fn game() -> FakeSetup {
    FakeSetup::gog(ID, "A Pretend Game")
}

/// An installer in a folder of its own.
struct World {
    folder: TempDir,
    exe: PathBuf,
    memory: Memory,
}

impl World {
    fn new(setup: &FakeSetup) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let exe = setup.write(folder.path(), "setup_pretend").unwrap();
        Self { folder, exe, memory: Memory::default() }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn read(&self) -> Result<Setup, Refusal> {
        read(&self.exe, Duration::ZERO, &self.memory)
    }
}

#[track_caller]
fn known(setup: &FakeSetup) -> Setup {
    World::new(setup).read().unwrap()
}

#[track_caller]
fn refused(setup: &FakeSetup) -> Refusal {
    World::new(setup).read().expect_err("a refusal")
}

/// The detail of an installer that cannot be read.
#[track_caller]
fn unreadable(setup: &FakeSetup) -> String {
    match refused(setup) {
        Refusal::Unreadable(why) => why,
        other => panic!("{other:?}"),
    }
}

fn wants(language: &str, bits: Bits) -> Wants {
    Wants { language: language.into(), bits }
}

fn english() -> Wants {
    wants("en-US", B64)
}

/// The paths of the files, without GOG's notes.
#[track_caller]
fn paths(setup: &Setup, wants: &Wants) -> Vec<String> {
    let files = setup.files(wants).unwrap().files;
    files.into_iter().map(|f| f.path).filter(|p| !p.starts_with("goggame-")).collect()
}

fn hex(bytes: &[u8]) -> String {
    Md5::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn age(path: &Path, seconds: u64) {
    let file = File::options().write(true).open(path).unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(seconds)).unwrap();
}

// ---- what the page shows

#[test]
fn an_installer_is_known_before_unpacking() {
    let world = World::new(&game().version("28385_fix").file("play.exe", b"program").file("data/a.dat", &[7; 5000]));
    let setup = world.read().unwrap();
    assert_eq!((setup.id.as_str(), setup.title.as_str()), (ID, "A Pretend Game"));
    assert_eq!((setup.version.as_str(), setup.build.as_deref()), ("28385_fix", Some("123456")));
    let notes = setup.notes.as_ref().unwrap();
    assert_eq!((notes.game_id.as_str(), notes.is_addon()), (ID, false));
    assert_eq!(notes.main.as_ref().unwrap().path, "play.exe");
    assert_eq!(setup.languages, ["en-US"]);
    assert!(setup.has_64 && !setup.asks_language);
    assert_eq!(setup.bits(), B64);
    assert_eq!((setup.concerns.len(), setup.brings.len()), (0, 0));

    let size = fs::metadata(&world.exe).unwrap().len();
    assert_eq!((setup.exe.as_path(), setup.slices.len(), setup.installer_bytes), (world.exe.as_path(), 0, size));
    assert_eq!((setup.stamp.len(), setup.stamp[0].path.as_path(), setup.stamp[0].size), (1, world.exe.as_path(), size));
    assert_eq!(setup.stamp[0].time, fs::metadata(&world.exe).unwrap().modified().unwrap());
    let info = setup.files(&english()).unwrap().files.pop().unwrap();
    assert_eq!(info.path, format!("goggame-{ID}.info"));
    assert_eq!(setup.bytes(&english()), 7 + 5000 + info.size);
}

#[test]
fn a_dlc_says_which_game_it_belongs_to() {
    let setup = known(&FakeSetup::gog("55", "A Pretend DLC").addon_of(ID).file("dlc/a", b"a"));
    let notes = setup.notes.unwrap();
    assert!(notes.is_addon() && notes.main.is_none());
    assert_eq!((setup.id.as_str(), notes.root_id.as_str()), ("55", ID));
}

#[test]
fn title_version_and_build_have_other_sources_if_the_notes_say_nothing() {
    let info = |name: &str, build: &str| format!(r#"{{"gameId":"{ID}","rootGameId":"{ID}","name":"{name}"{build}}}"#);
    let title = |setup: &FakeSetup| known(&setup.clone().file("a", b"a")).title;
    assert_eq!(title(&game().info(&info("From the Notes®  ", ""))), "From the Notes");
    assert_eq!(title(&game().info(&info("®", ""))), "A Pretend Game");
    assert_eq!(title(&FakeSetup::gog(ID, " Of  the Installer™\u{202e}\n").info("")), "Of the Installer");
    assert_eq!(title(&FakeSetup::gog(ID, "®").info("")), format!("GOG game {ID}"));

    let version = |setup: FakeSetup| {
        let setup = known(&setup.file("a", b"a"));
        (setup.version, setup.build)
    };
    // The version of the installer names the build too, but the notes know better.
    assert_eq!(version(game().info("")), ("1.0".into(), Some("123456".into())));
    assert_eq!(version(game().info(&info("X", ""))), ("1.0".into(), None));
    assert_eq!(version(game().info(&info("X", r#","buildId":"9""#))), ("1.0".into(), Some("9".into())));
    assert_eq!(version(game().info("").build_id("")), ("1.0".into(), None));
    assert_eq!(version(game().info("").build_id("").version("2 [beta]")), ("2 [beta]".into(), None));
    assert_eq!(version(game().info("").build_id("").version("")), (String::new(), None));
}

#[test]
fn texts_from_an_installer_are_safe_to_show() {
    let bad = "\u{1b}[31m\u{202e}";
    let long = "x".repeat(5000);
    let entry = FakeEntry::new(&format!("{{sys}}\\{bad}{long}"), b"x");
    let setup = known(
        &FakeSetup::gog(ID, &format!("{bad}{long}"))
            .info("")
            .version(&format!("{bad}{long}"))
            .file("a", b"a")
            .entry(entry)
            .run(&format!("{{app}}\\{bad}{long}.exe"), "")
            .dependency(&format!("__redist/{}/x.exe", "y".repeat(200)), b"x"),
    );
    let mut texts = vec![setup.title.clone(), setup.version.clone()];
    texts.extend(setup.concerns.iter().map(ToString::to_string));
    assert_eq!(texts.len(), 5);
    texts.push(unreadable(&game().file("a", b"a").entry(FakeEntry::new(&format!("{{app}}/{bad}{long}"), b"x"))));
    texts.push(unreadable(&game().file_when("a", b"a", &When::check(&format!("{bad}{long}")))));
    for text in texts {
        assert!(!text.contains(['\u{1b}', '\u{202e}']) && text.len() < 400, "{text:?}");
    }
}

#[test]
fn notes_that_do_not_belong_to_the_installer_are_not_believed() {
    let other = r#"{"gameId":"77","rootGameId":"77","name":"Another Game"}"#;
    for info in [other, "{ not json", ""] {
        let setup = known(&game().info(info).file("a", b"a"));
        assert_eq!((setup.notes, setup.title.as_str()), (None, "A Pretend Game"), "{info}");
    }
    // Only the file for this game counts, at the top of its folder, in whatever case.
    let own = format!(r#"{{"gameId":"{ID}","rootGameId":"{ID}","name":"Right"}}"#);
    let setup = game()
        .info("")
        .file("goggame-77.info", other.as_bytes())
        .file(&format!("sub/goggame-{ID}.info"), other.as_bytes())
        .file(&format!("GOGGAME-{ID}.INFO"), own.as_bytes());
    assert_eq!(known(&setup).title, "Right");
}

// ---- which files

#[test]
fn files_say_everything_that_unpacking_needs() {
    let large: Vec<u8> = (0..2500_u32).map(|n| (n % 251) as u8).collect();
    let setup = game()
        .part_size(1000)
        .file("data/large.dat", &large)
        .file("empty.txt", b"")
        .file("small.txt", b"small")
        .folder("{app}/saves\\deep")
        .folder("{app}/data")
        .folder("{app}/__redist/x")
        .folder("{commonappdata}/other");
    let contents = known(&setup).files(&english()).unwrap();
    assert_eq!(contents.folders, ["saves/deep"]);
    let [first, empty, small, info] = contents.files.as_slice() else { panic!("{:?}", contents.files) };
    assert_eq!((first.path.as_str(), first.size), ("data/large.dat", 2500));
    assert_eq!(first.checksum, hex(&large));
    let Stored::InParts(parts) = &first.stored else { panic!("{first:?}") };
    // The installer's first entry is its uninstaller.
    assert_eq!(parts.iter().map(|p| (p.entry, p.size)).collect::<Vec<_>>(), [(1, 1000), (2, 1000), (3, 500)]);
    assert_eq!((empty.path.as_str(), empty.size, &empty.stored), ("empty.txt", 0, &Stored::Whole { entry: 4 }));
    // The SHA-1 of nothing, which the library compares.
    assert_eq!(empty.checksum, "DA39A3EE5E6B4B0D3255BFEF95601890AFD80709");
    assert!(matches!(&small.stored, Stored::InParts(parts) if parts.len() == 1 && parts[0].entry == 5));
    assert!(info.path.ends_with(".info"));
}

#[test]
fn a_language_and_bits_choose_the_files() {
    let setup = known(
        &game()
            .languages(&[("german", 1031), ("english", 1033), ("polish", 1045)])
            .file_when("all", b"1", &When::default())
            .file_when("en", b"22", &When::gog("en-US#", ""))
            .file_when("de", b"333", &When::gog("de-DE#", ""))
            .file_when("fr-64", b"4444", &When::gog("fr-FR#", "64#"))
            .file_when("32", b"55555", &When::gog("", "32#"))
            .file_when("64", b"666666", &When::gog("", "64#"))
            .file_when("inno", b"7777777", &When { languages: "german polish".into(), ..When::default() })
            .file_when("old", b"88888888", &When { windows_below: (6, 0), ..When::default() })
            .file_when("xp", b"999999999", &When::check("isWinXP"))
            .folder_when("{app}/maps/de", &When::gog("de-DE#", "")),
    );
    // In the installer's own order, then the others.
    assert_eq!(setup.languages, ["de-DE", "en-US", "pl-PL", "fr-FR"]);
    assert!(setup.has_64 && setup.asks_language);
    assert_eq!(paths(&setup, &wants("en-US", B64)), ["all", "en", "64"]);
    assert_eq!(paths(&setup, &wants("de-DE", B64)), ["all", "de", "64", "inno"]);
    assert_eq!(paths(&setup, &wants("fr-FR", B64)), ["all", "fr-64", "64"]);
    assert_eq!(paths(&setup, &wants("fr-FR", B32)), ["all", "32"]);
    assert_eq!(setup.files(&wants("de-DE", B64)).unwrap().folders, ["maps/de"]);
    assert_eq!(setup.files(&wants("en-US", B64)).unwrap().folders, [""; 0]);
    // The notes are for English only.
    assert_eq!(setup.bytes(&wants("de-DE", B64)), 1 + 3 + 6 + 7);
}

#[test]
fn nothing_at_all_for_a_choice_is_said() {
    let setup = known(&game().file("a", b"a"));
    let refused = setup.files(&wants("de-DE", B64)).unwrap_err();
    assert_eq!(refused, Refusal::Unreadable("it has no files for de-DE".into()));
    assert_eq!(setup.bytes(&wants("de-DE", B64)), 0);
    assert!(unreadable(&game().info("").entry(FakeEntry::new("{tmp}\\a", b"a"))).contains("no files"));
}

#[test]
fn there_are_32_bits_if_there_are_no_64() {
    let has_64 = |all: &[&str]| {
        let start = game().info("");
        let setup = all
            .iter()
            .enumerate()
            .fold(start, |s, (n, bits)| s.file_when(&format!("f{n}"), b"x", &When::gog("en-US#", bits)));
        let setup = known(&setup);
        assert_eq!(setup.bits(), if setup.has_64 { B64 } else { B32 });
        setup.has_64
    };
    assert!(has_64(&["32#64#"]) && has_64(&[""]) && has_64(&["32#", "64#"]) && has_64(&["32#64#", "64#"]));
    // The program itself is only for 32 bits, so choosing 64 would leave it out.
    assert!(!has_64(&["32#64#", "32#"]) && !has_64(&["32#"]));
}

/// They only choose between two folders of Windows.
#[test]
fn the_flags_for_32_and_64_bits_leave_nothing_out() {
    let entry = |name: &str, flags| FakeEntry::new(&format!("{{app}}/{name}"), b"x").flags(flags);
    let setup = known(&game().entry(entry("a", FakeEntry::BITS_32)).entry(entry("b", FakeEntry::BITS_64)).info(""));
    for bits in [B32, B64] {
        assert_eq!(paths(&setup, &wants("en-US", bits)), ["a", "b"]);
    }
}

#[test]
fn names_that_differ_in_case_are_joined_and_the_same_file_twice_is_one() {
    let setup = game().file("Data/a", b"a").file("data/B", b"b").file("DATA/A", b"a").folder("{app}/dAtA/Sub");
    let contents = known(&setup).files(&english()).unwrap();
    assert_eq!(contents.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>()[..2], ["Data/a", "Data/B"]);
    assert_eq!((contents.files.len(), contents.folders), (3, vec!["Data/Sub".to_string()]));

    let why = unreadable(&game().file("a", b"one").file("A", b"two"));
    assert!(why.contains("two different things called \"A\""), "{why}");
    // Each language on its own is fine here.
    let both = game().file_when("a", b"one", &When::gog("en-US#", "")).file_when("a", b"two", &When::gog("de-DE#", ""));
    assert_eq!(paths(&known(&both), &english()), ["a"]);
}

#[test]
fn one_bad_name_refuses_the_whole_installer() {
    for name in ["../a", "a//b", "C:/a", "a/CON", "a. ", "a\u{1}b"] {
        let why = unreadable(&game().file("good", b"x").file(name, b"x"));
        assert!(why.contains("cannot be used"), "{name}: {why}");
        assert!(unreadable(&game().file("good", b"x").folder(&format!("{{app}}/{name}"))).contains("cannot be used"));
    }
}

// ---- what is not understood

#[test]
fn an_unknown_condition_matters_only_on_files_of_the_game() {
    let odd = When::check("HasPlugin('x')");
    let why = unreadable(&game().file("a", b"a").file_when("b", b"b", &odd));
    assert!(why.contains("HasPlugin('x')"), "{why}");
    assert!(unreadable(&game().file("a", b"a").folder_when("{app}/x", &odd)).contains("HasPlugin"));

    let elsewhere = ["{tmp}\\b", "{app}\\webcache.zip", "{commonappdata}\\GOG.com\\x\\y"];
    let setup = elsewhere
        .iter()
        .fold(game().file("a", b"a"), |setup, to| setup.entry(FakeEntry::new(to, b"b").when(odd.clone())));
    let setup = known(&setup.folder_when("{group}/x", &odd));
    assert_eq!((paths(&setup, &english()), setup.concerns), (vec!["a".to_string()], vec![]));
}

#[test]
fn components_and_tasks_follow_the_usual_choice() {
    let when =
        |components: &str, tasks: &str| When { components: components.into(), tasks: tasks.into(), ..When::default() };
    let start = game()
        .info("")
        .setup_type("full", false)
        .setup_type("custom", true)
        .component("main", "full,custom")
        .component("extra", "custom")
        .component_when("odd", "full", "Odd")
        .task("icon", true)
        .task("more", false)
        .task_when("strange", true, "Odd");
    let setup = start
        .clone()
        .file_when("main", b"1", &when("main", ""))
        .file_when("extra", b"2", &when("extra", ""))
        .file_when("either", b"3", &when("extra main", ""))
        .file_when("icon", b"4", &when("", "icon"))
        .file_when("more", b"5", &when("", "more"));
    assert_eq!(paths(&known(&setup), &english()), ["main", "either", "icon"]);
    // With a check of its own, or unknown, nobody can say what the usual choice is.
    for unclear in [when("odd", ""), when("none", ""), when("", "strange"), when("main and extra", "")] {
        let why = unreadable(&start.clone().file("a", b"a").file_when("b", b"b", &unclear));
        assert!(why.contains("component") || why.contains("task"), "{why}");
    }
}

/// The entries of one file, to be changed before they are added.
fn parts() -> Vec<FakeEntry> {
    FakeEntry::parts("large", b"0123456789", 4, &When::gog("en-US#", ""))
}

fn with(entries: Vec<FakeEntry>) -> FakeSetup {
    entries.into_iter().fold(game().file("a", b"a"), FakeSetup::entry)
}

#[test]
fn the_parts_of_a_file_must_be_complete_and_in_order() {
    assert_eq!(paths(&known(&with(parts())), &english()), ["a", "large"]);
    let damaged = Refusal::Damaged("large".into());

    let mut cut = parts();
    cut.pop();
    assert_eq!(refused(&with(cut.clone()).info("")), damaged);
    // Another file begins too early.
    assert_eq!(refused(&with(cut).file("next", b"x")), damaged);

    let mut between = parts();
    between.insert(1, FakeEntry::new("{tmp}\\x", b"x"));
    assert_eq!(refused(&with(between)), damaged);

    let mut others = parts();
    others[1].when.check = "check_if_install('de-DE#','','')".into();
    assert_eq!(refused(&with(others)), damaged);

    let mut more = parts();
    more.push(more[1].clone());
    assert_eq!(refused(&with(more)), damaged);
    // A part of nothing.
    let alone = game().entry(parts().remove(1)).file("a", b"a");
    assert_eq!(refused(&alone), Refusal::Damaged("setup_pretend.exe".into()));

    // The two places that name the size of a stored part differ.
    let mut lie = parts();
    lie[2].contents.push(0);
    assert_eq!(refused(&with(lie)), damaged);

    let mut odd = parts();
    odd[1].when.after = "after_something()".into();
    let why = unreadable(&with(odd));
    assert!(why.contains("after_something()"), "{why}");
}

#[test]
fn the_parts_of_other_things_are_passed_over() {
    let galaxy = FakeEntry::parts("webcache.zip", b"0123456789", 4, &When::gog("en-US#", ""));
    let setup = galaxy.into_iter().fold(game(), FakeSetup::entry).part_size(4);
    let setup = known(&setup.dependency("__redist/ISI/script.exe", b"0123456789").file("a", b"a"));
    assert_eq!((paths(&setup, &english()), setup.concerns), (vec!["a".to_string()], vec![]));
}

/// The sizes in `after_install`, with nothing behind them.
fn promising(sizes: &[u64]) -> FakeSetup {
    let md5 = hex(b"");
    let mut setup = game().file("a", b"a");
    for (n, size) in sizes.iter().enumerate() {
        let before = if n == 0 { format!("before_install('{md5}', 'large', {})", sizes.len()) } else { String::new() };
        let after = format!("after_install('{md5}', 1, {size})");
        setup = setup.entry(FakeEntry::new("{tmp}\\x", b"x").when(When { before, after, ..When::default() }));
    }
    setup
}

#[test]
fn sizes_have_a_limit_and_their_sum_does_not_overflow() {
    const TERABYTE: u64 = 1_000_000_000_000;
    let setup = known(&promising(&[TERABYTE, TERABYTE - 1_000_000]));
    assert!(setup.bytes(&english()) > 2 * TERABYTE - 2_000_000);
    for sizes in [&[2 * TERABYTE][..], &[TERABYTE, TERABYTE], &[u64::MAX, 2], &[u64::MAX, u64::MAX, 2]] {
        assert!(unreadable(&promising(sizes)).contains("too large"), "{sizes:?}");
    }
}

#[test]
fn flags_that_change_what_happens_to_a_file_are_looked_at() {
    const DELETE_AFTER_INSTALL: u32 = 1 << 3;
    const REGISTER: u32 = 1 << 4;
    let start = game().info("").file("a", b"a");
    let setup = known(&start.clone().entry(FakeEntry::new("{app}\\temporary", b"x").flags(DELETE_AFTER_INSTALL)));
    assert_eq!(paths(&setup, &english()), ["a"]);
    assert_eq!(setup.concerns, [Concern::Files { first: "{app}\\temporary".into(), count: 1 }]);

    let setup = known(&start.entry(FakeEntry::new("{app}\\x.dll", b"x").flags(REGISTER)));
    assert_eq!((paths(&setup, &english()).len(), setup.concerns), (2, vec![Concern::Registry]));
}

// ---- "This game may not start"

#[test]
fn what_may_be_missing_is_named() {
    let concerns = |setup: FakeSetup| known(&setup.file("a", b"a")).concerns;
    assert_eq!(concerns(game().dependency("__redist/dotNet4/x.exe", b"x")), [Concern::WindowsPart(".NET".into())]);
    // Two files of one part are one concern, and running it is no second one.
    let twice = game()
        .dependency("__redist/PhysX/x.exe", b"x")
        .dependency("__redist/PhysX/y.exe", b"y")
        .run("{app}/__redist/PhysX/x.exe", "/quiet");
    assert_eq!(concerns(twice), [Concern::WindowsPart("PhysX".into())]);
    assert_eq!(concerns(game().run("{app}\\tools\\setup.exe", "")), [Concern::Program("setup.exe".into())]);
    let files = game()
        .entry(FakeEntry::new("{sys}\\x.dll", b"x"))
        .entry(FakeEntry::new("{userdocs}\\y", b"y"))
        .entry(FakeEntry::new("{code:Where}\\z", b"z"));
    assert_eq!(concerns(files), [Concern::Files { first: "{sys}\\x.dll".into(), count: 3 }]);
    // Only the name of a file says something to a player.
    let said = |count| Concern::Files { first: "{userdocs}\\Dark Cave\\cave.ini".into(), count }.to_string();
    assert_eq!(said(1), "A file belongs in another folder of Windows: cave.ini");
    assert_eq!(said(3), "3 files belong in other folders of Windows, such as cave.ini");
}

#[test]
fn only_gogs_own_values_in_the_registry_are_no_concern() {
    let concerns = |root, key: &str| known(&game().file("a", b"a").registry(root, key, "x", "y")).concerns;
    for key in ["SOFTWARE\\GOG.com\\Games\\1", "Software\\gog.com", "SOFTWARE\\WOW6432Node\\GOG.com\\x"] {
        assert_eq!(concerns(LOCAL_MACHINE, key), [], "{key}");
    }
    assert_eq!(concerns(CURRENT_USER, "SOFTWARE\\GOG.com\\x"), []);
    for key in ["SOFTWARE\\GOG.community", "SOFTWARE\\Maker\\Game", "SOFTWARE", "", "GOG.com", "{code:Key}"] {
        assert_eq!(concerns(LOCAL_MACHINE, key), [Concern::Registry], "{key}");
    }
    assert_eq!(concerns(0, "SOFTWARE\\GOG.com\\x"), [Concern::Registry]);
}

#[test]
fn a_script_of_gogs_is_a_concern_if_it_does_more_than_name_the_saves() {
    let action = |name: &str| format!(r#"{{"actions":[{{"install":{{"action":"{name}"}}}}]}}"#);
    let concerns =
        |script: &str| known(&game().file("a", b"a").file(&format!("goggame-{ID}.script"), script.as_bytes())).concerns;
    assert_eq!(concerns(&action("savePath")), []);
    for script in [action("setRegistry"), "{ damaged".into(), String::new()] {
        assert_eq!(concerns(&script), [Concern::Script], "{script}");
    }
    // One that belongs to a DLC inside counts too.
    let other = game().file("a", b"a").file("GOGGAME-9.script", action("Execute").as_bytes());
    assert_eq!(known(&other).concerns, [Concern::Script]);
}

#[test]
fn what_proton_brings_is_told_and_is_no_concern() {
    let setup = known(
        &game()
            .file("a", b"a")
            .dependency("__redist/MSVC2026/VC_redist.x86.exe", b"1")
            .dependency("__redist/MSVC2026_x64/VC_redist.x64.exe", b"2")
            .dependency("__redist/DirectX/DXSETUP.exe", b"3")
            .dependency("__redist/ISI/scriptinterpreter.exe", b"4")
            .run("{app}/__redist/MSVC2026/VC_redist.x86.exe", "/quiet"),
    );
    assert_eq!((setup.brings, setup.concerns), (vec!["Visual C++", "DirectX"], vec![]));
}

#[test]
fn many_concerns_are_cut_short_and_say_so() {
    let setup = (0..50).fold(game().file("a", b"a"), |setup, n| setup.run(&format!("{{app}}\\{n}.exe"), ""));
    let concerns = known(&setup).concerns;
    assert_eq!((concerns.len(), concerns.last()), (21, Some(&Concern::More)));
}

// ---- reading the notes alone

/// Contents that are quick to write and small when packed.
fn zeros(megabytes: usize) -> FakeEntry {
    FakeEntry::new("{app}/zeros", &vec![0; megabytes * 1_000_000])
}

#[test]
fn notes_are_read_alone_only_if_little_has_to_be_unpacked_for_them() {
    let script = br#"{"actions":[{"install":{"action":"savePath"}}]}"#;
    let solid = |megabytes| {
        let start = game().in_one_chunk().chunks_in_lzma2(1 << 26).entry(zeros(megabytes));
        known(&start.file(&format!("goggame-{ID}.script"), script))
    };
    let near = solid(60);
    assert!(near.notes.is_some() && near.concerns.is_empty());
    // What the script does is not known either, which is said.
    let far = solid(65);
    assert_eq!((far.notes, far.title.as_str(), far.build.as_deref()), (None, "A Pretend Game", Some("123456")));
    assert_eq!(far.concerns, [Concern::Script]);
    // Each file in a chunk of its own, as GOG does it: size does not matter.
    assert!(known(&game().entry(zeros(65))).notes.is_some());
}

/// The part says it has a few bytes and unpacks to many.
#[test]
fn notes_that_unpack_to_more_than_a_megabyte_are_not_read() {
    let info = format!(r#"{{"gameId":"{ID}","rootGameId":"{ID}","name":"X"{}}}"#, " ".repeat(2_000_000));
    assert_eq!(known(&game().info(&info).file("a", b"a")).notes, None);
    let mut entries = FakeEntry::parts(&format!("goggame-{ID}.info"), info.as_bytes(), 10_000_000, &When::default());
    entries[0].when.after = format!("after_install('{}', {}, 10)", hex(b""), entries[0].contents.len());
    let setup = entries.into_iter().fold(game().info("").file("a", b"a"), FakeSetup::entry);
    assert_eq!(known(&setup).notes, None);
}

#[test]
fn damaged_notes_do_not_stop_the_rest() {
    let mut entries = FakeEntry::parts(&format!("goggame-{ID}.info"), b"{}", 10, &When::default());
    entries[0].checksum = Some([1; 20]);
    let setup = entries.into_iter().fold(game().info("").file("a", b"a"), FakeSetup::entry);
    assert_eq!(known(&setup).notes, None);
}

// ---- why not

#[test]
fn only_gogs_installers_are_read() {
    assert_eq!(refused(&game().file("a", b"a").publisher("Somebody Else")), Refusal::NotGog);
    assert_eq!(refused(&game().file("a", b"a").publisher("")), Refusal::NotGog);
    for id in ["", "{{0A1B}", "GOGPACKGAME", "12 34", "123456789012345678901"] {
        assert_eq!(refused(&game().file("a", b"a").app_id(id)), Refusal::NotGog, "{id}");
    }
    let folder = tempfile::tempdir().unwrap();
    let place = |name: &str, bytes: &[u8]| {
        let path = folder.path().join(name);
        fs::write(&path, bytes).unwrap();
        read(&path, Duration::ZERO, &Memory::default()).unwrap_err()
    };
    assert_eq!(place("a.exe", &FakeExe::gui().product("Some Game").build()), Refusal::NotGog);
    assert_eq!(place("b.exe", b""), Refusal::NotGog);
    // Neither a folder nor a file that is not there is an installer.
    for path in [folder.path().to_path_buf(), folder.path().join("none.exe")] {
        assert!(matches!(read(&path, Duration::ZERO, &Memory::default()), Err(Refusal::Unreadable(_))));
    }
}

#[test]
fn a_password_or_another_version_of_inno_setup_is_named() {
    assert!(unreadable(&game().file("a", b"a").needs_password()).contains("password"));
    let mut built = game().file("a", b"a").build();
    let at = built.exe.windows(7).position(|w| w == b"(5.6.2)").unwrap();
    built.exe[at + 1] = b'9';
    let folder = tempfile::tempdir().unwrap();
    let exe = built.write(folder.path(), "setup").unwrap();
    let Err(Refusal::Unreadable(why)) = read(&exe, Duration::ZERO, &Memory::default()) else { panic!() };
    assert!(why.contains("9.6.2"), "{why}");
}

#[test]
fn an_installer_that_is_cut_off_is_damaged() {
    let world = World::new(&game().file("a", &[1; 5000]));
    let whole = fs::read(&world.exe).unwrap();
    let damaged = Err(Refusal::Damaged("setup_pretend.exe".into()));
    let headers = whole.windows(10).position(|w| w == b"Inno Setup").unwrap();
    for length in [whole.len() - 1, headers + 1000, headers + 100] {
        fs::write(&world.exe, &whole[..length]).unwrap();
        assert_eq!(world.read().map(|_| ()), damaged, "{length}");
    }
    let mut hurt = whole;
    hurt[headers + 200] ^= 1;
    fs::write(&world.exe, &hurt).unwrap();
    assert_eq!(world.read().map(|_| ()), damaged);
}

#[test]
fn older_installers_with_rar_files_are_recognised() {
    const RAR: &[u8] = b"Rar!\x1a\x07\x00and so on";
    // In place of a slice, or beside an installer that has its own data in it.
    let sliced = World::new(&game().file("a", &[1; 500]).in_slices(300));
    fs::write(sliced.path("setup_pretend-1.bin"), RAR).unwrap();
    assert_eq!(sliced.read().unwrap_err(), Refusal::RarParts);

    let whole = World::new(&game().file("a", b"a"));
    assert!(whole.read().is_ok());
    fs::write(whole.path("setup_pretend-1.bin"), RAR).unwrap();
    assert_eq!(whole.read().unwrap_err(), Refusal::RarParts);
    fs::write(whole.path("setup_pretend-1.bin"), b"something else").unwrap();
    assert!(whole.read().is_ok());
}

#[test]
fn refusals_have_the_words_of_the_page() {
    for (refusal, text) in [
        (Refusal::NotGog, "This needs installing, and is not from GOG. MachineCove can only unpack GOG's installers."),
        (Refusal::RarParts, "This is an older kind of GOG installer that MachineCove cannot unpack."),
        (Refusal::Unreadable("why".into()), "MachineCove cannot read this installer: why"),
        (Refusal::PartMissing("x-1.bin".into()), "A part is missing: x-1.bin. Copy it next to the installer."),
        (Refusal::Damaged("x".into()), "This installer is damaged at x. Copy it again."),
        (Refusal::Copying, "Still copying"),
    ] {
        assert_eq!(refusal.to_string(), text);
    }
}

// ---- parts beside the installer

fn sliced() -> World {
    let noise: Vec<u8> = (0..700_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
    World::new(&game().file("a", &noise).in_slices(400))
}

#[test]
fn the_parts_are_listed_and_counted() {
    let world = sliced();
    let setup = world.read().unwrap();
    assert_eq!(setup.slices, [1, 2, 3].map(|n| world.path(&format!("setup_pretend-{n}.bin"))));
    assert!(setup.notes.is_some());
    let all = [&[world.exe.clone()][..], &setup.slices].concat();
    assert_eq!(setup.stamp.iter().map(|s| s.path.clone()).collect::<Vec<_>>(), all);
    let bytes = all.iter().map(|p| fs::metadata(p).unwrap().len()).sum::<u64>();
    assert_eq!(setup.installer_bytes, bytes);
}

#[test]
fn a_missing_part_is_named_and_seen_when_it_arrives() {
    let world = sliced();
    let second = world.path("setup_pretend-2.bin");
    let away = world.path("away");
    for known_before in [false, true] {
        if known_before {
            world.read().unwrap();
        }
        fs::rename(&second, &away).unwrap();
        assert_eq!(world.read().unwrap_err(), Refusal::PartMissing("setup_pretend-2.bin".into()));
        fs::rename(&away, &second).unwrap();
        assert!(world.read().unwrap().notes.is_some());
    }
    // A folder of that name is no part.
    fs::rename(&second, &away).unwrap();
    fs::create_dir(&second).unwrap();
    assert_eq!(world.read().unwrap_err(), Refusal::PartMissing("setup_pretend-2.bin".into()));
}

#[test]
fn a_part_that_is_cut_off_or_something_else_is_damaged() {
    let world = sliced();
    let part = world.path("setup_pretend-2.bin");
    let whole = fs::read(&part).unwrap();
    world.read().unwrap();
    for bytes in [&whole[..whole.len() - 1], &whole[..5], b"", b"something else that is long enough"] {
        fs::write(&part, bytes).unwrap();
        assert_eq!(world.read().unwrap_err(), Refusal::Damaged("setup_pretend-2.bin".into()));
    }
}

#[test]
fn files_that_just_changed_are_still_copying() {
    let world = sliced();
    let minute = Duration::from_secs(60);
    let read = |settle| read(&world.exe, settle, &world.memory).map(|_| ());
    assert_eq!(read(minute), Err(Refusal::Copying));
    // An old time does not help: copying programs keep it.
    for name in ["setup_pretend.exe", "setup_pretend-1.bin", "setup_pretend-2.bin", "setup_pretend-3.bin"] {
        age(&world.path(name), 86_400);
    }
    assert_eq!(read(minute), Err(Refusal::Copying));
    assert_eq!(read(Duration::ZERO), Ok(()));

    std::thread::sleep(Duration::from_millis(1100));
    let short = Duration::from_secs(1);
    assert_eq!(read(short), Ok(()));
    // One part changes again. That is noticed, although the installer itself is known.
    age(&world.path("setup_pretend-2.bin"), 50_000);
    assert_eq!(read(short), Err(Refusal::Copying));
    // With a part missing while others arrive, it is probably on its way.
    fs::remove_file(world.path("setup_pretend-3.bin")).unwrap();
    assert_eq!(read(short), Err(Refusal::Copying));
}

#[test]
fn a_part_with_the_name_of_an_unfinished_copy_is_still_copying() {
    let world = sliced();
    let part = world.path("setup_pretend-3.bin");
    fs::rename(&part, world.path("setup_pretend-3.bin.filepart")).unwrap();
    assert_eq!(world.read().unwrap_err(), Refusal::Copying);
}

// ---- remembering

#[test]
fn a_changed_installer_is_read_again() {
    let world = World::new(&game().file("a", b"a"));
    assert_eq!(world.read().unwrap().title, "A Pretend Game");
    assert_eq!(world.memory.count(), 1);
    assert_eq!(world.read().unwrap(), world.read().unwrap());
    assert_eq!(world.memory.count(), 1);
    // The same size, and only the time tells.
    FakeSetup::gog(ID, "A Changed Game").file("a", b"a").write(world.folder.path(), "setup_pretend").unwrap();
    assert_eq!(world.read().unwrap().title, "A Changed Game");
    assert_eq!(world.memory.count(), 1, "the old one is forgotten");
}

#[test]
fn only_so_many_installers_are_remembered() {
    let folder = tempfile::tempdir().unwrap();
    let built = game().file("a", b"a").build();
    let memory = Memory::default();
    for n in 0..510 {
        let exe = built.write(folder.path(), &format!("setup_{n}")).unwrap();
        read(&exe, Duration::ZERO, &memory).unwrap();
    }
    // Some people have hundreds. If a scan has more than are kept, it reads every one of them again.
    assert_eq!(memory.count(), 500);
}

// ---- hostile files

/// Reads damaged bytes and asks for everything that is known. Whatever comes out, nothing may panic.
fn survives(folder: &Path, bytes: &[u8]) -> Result<(), Refusal> {
    let exe = folder.join("setup.exe");
    fs::write(&exe, bytes).unwrap();
    let setup = read(&exe, Duration::ZERO, &Memory::default());
    // A panic inside is caught, but it should not happen.
    assert_ne!(setup.as_ref().err(), Some(&Refusal::panicked()));
    let setup = setup?;
    for language in ["en-US", "de-DE"] {
        for bits in [B32, B64] {
            let _ = setup.files(&wants(language, bits));
        }
    }
    Ok(())
}

fn varied() -> FakeSetup {
    game()
        .part_size(700)
        .languages(&[("english", 1033), ("german", 1031)])
        .file("data/a.dat", &[3; 1500])
        .file_when("de.txt", b"Hallo", &When::gog("de-DE#", "64#"))
        .file("empty", b"")
        .dependency("__redist/dotNet4/x.exe", b"part")
        .folder("{app}/x\\y")
        .registry(LOCAL_MACHINE, "SOFTWARE\\GOG.com\\1", "a", "b")
        .run("{app}/x.exe", "")
        .setup_type("full", false)
        .component("main", "full")
        .task("icon", true)
}

#[test]
fn an_installer_may_end_anywhere() {
    let folder = tempfile::tempdir().unwrap();
    for setup in [varied(), varied().headers_in_lzma(1 << 20).chunks_in_lzma2(1 << 20)] {
        let whole = setup.build().exe;
        assert_eq!(survives(folder.path(), &whole), Ok(()));
        for length in (0..whole.len()).step_by(97) {
            assert!(survives(folder.path(), &whole[..length]).is_err(), "{length}");
        }
    }
}

/// Changes a byte of a header stream, and corrects the checksum of its block, so that the change is read.
fn hurt(mut exe: Vec<u8>, at: usize, byte: u8) -> Vec<u8> {
    let start = exe.windows(10).position(|w| w == b"Inno Setup").unwrap() + 64;
    let size = u32::from_le_bytes(exe[start + 4..start + 8].try_into().unwrap()) as usize;
    let blocks = start + 9..start + 9 + size;
    let at = blocks.start + at % size;
    exe[at] = byte;
    let block = blocks.start + (at - blocks.start) / 4100 * 4100;
    let end = (block + 4100).min(blocks.end);
    let sum = crc32fast::hash(&exe[block + 4..end]);
    exe[block..block + 4].copy_from_slice(&sum.to_le_bytes());
    exe
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1000, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn any_changed_byte_is_survived(at in any::<prop::sample::Index>(), byte in any::<u8>(), packed in any::<bool>()) {
        static BUILT: std::sync::LazyLock<[Vec<u8>; 2]> = std::sync::LazyLock::new(|| {
            [varied(), varied().headers_in_lzma(1 << 20).chunks_in_lzma2(1 << 20)].map(|setup| setup.build().exe)
        });
        let mut bytes = BUILT[usize::from(packed)].clone();
        let at = at.index(bytes.len());
        bytes[at] = byte;
        let _ = survives(tempfile::tempdir().unwrap().path(), &bytes);
    }

    #[test]
    fn any_changed_byte_behind_a_right_checksum_is_survived(at in any::<usize>(), byte in any::<u8>()) {
        static BUILT: std::sync::LazyLock<Vec<u8>> = std::sync::LazyLock::new(|| varied().build().exe);
        let _ = survives(tempfile::tempdir().unwrap().path(), &hurt(BUILT.clone(), at, byte));
    }
}
