#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::detect::Verdict;
use machinecove_engine::scan::{Found, ScanOptions, judge, scan};
use machinecove_testkit::{self as kit, FakeExe, gog_notes, write};
use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn settled() -> ScanOptions {
    ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() }
}

fn games(root: &Path) -> Vec<Found> {
    let mut results = scan(&[root.to_path_buf()], &settled());
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].problem, None);
    results.remove(0).games
}

#[track_caller]
fn one<'a>(games: &'a [Found], title: &str) -> &'a Found {
    games.iter().find(|g| g.title.text == title).unwrap_or_else(|| panic!("no {title:?} in {games:#?}"))
}

#[test]
fn the_example_game_is_found_with_its_real_title() {
    let dir = tempfile::tempdir().unwrap();
    let game = kit::ffrs(dir.path()).unwrap();
    let started = Instant::now();
    let found = games(dir.path());
    assert!(started.elapsed() < Duration::from_secs(1), "the 495 MB program must not be read in full");
    let g = one(&found, "FINAL FANTASY RESONANCE");
    assert_eq!(g.exe.as_deref(), Some(game.join("FFRS.exe").as_path()));
    assert_eq!(g.detection.verdict, Verdict::Sure);
}

#[test]
fn each_folder_is_one_game_and_awkward_names_work() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["Bob's Game", "東方紅魔郷", "Moon Quest"] {
        write(dir.path().join(name).join("Game Files/play.exe"), FakeExe::gui().product(name).build()).unwrap();
    }
    write(dir.path().join("Photos/a.jpg"), "x").unwrap();
    let found = games(dir.path());
    assert_eq!(found.len(), 4);
    for name in ["Bob's Game", "東方紅魔郷", "Moon Quest"] {
        assert!(one(&found, name).exe.is_some());
    }
    assert_eq!(one(&found, "Photos").detection.verdict, Verdict::NoProgram);
}

#[test]
fn a_folder_of_game_folders_is_opened() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path().join("Puzzle Games/Red Blocks/RedBlocks.exe"), FakeExe::gui().build()).unwrap();
    write(dir.path().join("Puzzle Games/Blue Blocks/BlueBlocks.exe"), FakeExe::gui().build()).unwrap();
    let found = games(dir.path());
    assert_eq!(found.len(), 2, "{found:#?}");
    one(&found, "Red Blocks");
    one(&found, "Blue Blocks");
}

#[test]
fn loose_programs_are_uncertain() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path().join("Tiny Game.exe"), FakeExe::gui().build()).unwrap();
    let found = games(dir.path());
    assert!(matches!(one(&found, "Tiny Game").detection.verdict, Verdict::Check(_)));
}

#[test]
fn games_still_being_copied_wait() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path().join("Moon Quest/MoonQuest.exe"), FakeExe::gui().build()).unwrap();
    write(dir.path().join("Star Quest/StarQuest.exe"), FakeExe::gui().build()).unwrap();
    write(dir.path().join("Star Quest/data/big.pak.filepart"), "half").unwrap();
    let found = games(dir.path());
    assert_eq!(one(&found, "Moon Quest").detection.verdict, Verdict::Sure);
    assert!(matches!(one(&found, "Star Quest").detection.verdict, Verdict::StillCopying(_)));
    // Without the marker, a folder that changed a moment ago waits too.
    let fresh =
        scan(&[dir.path().to_path_buf()], &ScanOptions { settle: Duration::from_secs(60), ..ScanOptions::default() });
    assert!(matches!(one(&fresh[0].games, "Moon Quest").detection.verdict, Verdict::StillCopying(_)));
}

#[test]
fn a_folder_that_cannot_be_read_is_reported() {
    let results = scan(&["/no/such/folder".into()], &settled());
    assert!(results[0].problem.is_some());
}

#[cfg(unix)]
#[test]
fn links_inside_a_game_are_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path().join("Moon Quest/MoonQuest.exe"), FakeExe::gui().build()).unwrap();
    std::os::unix::fs::symlink(dir.path(), dir.path().join("Moon Quest/loop")).unwrap();
    assert_eq!(games(dir.path()).len(), 1);
}

// ---- GOG's notes beside a game

const ID: &str = "1000000001";

/// A game of which the usual detection cannot say which program starts it.
fn unclear(root: &Path, name: &str) -> PathBuf {
    let place = root.join(name);
    for program in ["north.exe", "south.exe", "_windows/win64/Cave.exe", "_windows/win32/Cave.exe"] {
        write(place.join(program), FakeExe::gui().build()).unwrap();
    }
    place
}

fn note(place: &Path, name: &str, id: &str, root: &str, task: Option<(&str, &str, &str)>) {
    write(place.join(format!("goggame-{id}.info")), gog_notes(name, id, root, task)).unwrap();
}

fn only(root: &Path) -> Found {
    let mut found = games(root);
    assert_eq!(found.len(), 1, "{found:#?}");
    found.remove(0)
}

/// What the scan says about a game: title, program, verdict.
fn said(found: &Found) -> (String, Option<PathBuf>, Verdict) {
    (found.title.text.clone(), found.exe.clone(), found.detection.verdict.clone())
}

#[test]
fn gog_says_which_program_is_the_game_and_what_it_is_called() {
    let dir = tempfile::tempdir().unwrap();
    let place = unclear(dir.path(), "cave_28385");
    assert!(matches!(only(dir.path()).detection.verdict, Verdict::Check(_)));
    note(&place, "Dark Cave\u{ae}", ID, ID, Some(("_windows/win64/Cave.exe", "", "")));
    // DLC, one of them with a program, and with names that come before and after the game's.
    note(&place, "Dark Cave: Bats", "1000000000", ID, None);
    note(&place, "Dark Cave: Artbook", "1000000002", ID, Some(("north.exe", "", "")));
    let found = only(dir.path());
    assert_eq!(said(&found), ("Dark Cave".into(), Some(place.join("_windows/win64/Cave.exe")), Verdict::Sure));
    let start = found.by_gog.unwrap();
    assert_eq!(
        (start.exe.as_path(), start.start, start.arguments.as_deref()),
        (Path::new("_windows/win64/Cave.exe"), None, Some(""))
    );
    let ids: Vec<_> = found.gog.iter().map(|n| (n.game_id.as_str(), n.build.as_deref())).collect();
    assert_eq!(ids, [("1000000000", Some("77")), (ID, Some("77")), ("1000000002", Some("77"))]);
}

#[test]
fn letter_case_does_not_matter_and_the_exact_name_wins() {
    let dir = tempfile::tempdir().unwrap();
    let place = unclear(dir.path(), "Cave");
    write(
        place.join("GOGGAME-1.INFO"),
        gog_notes("Dark Cave", ID, ID, Some(("_Windows\\WIN64\\cave.EXE", "_WINDOWS", ""))),
    )
    .unwrap();
    let found = only(dir.path());
    assert_eq!(said(&found), ("Dark Cave".into(), Some(place.join("_windows/win64/Cave.exe")), Verdict::Sure));
    assert_eq!(found.by_gog.unwrap().start.as_deref(), Some(Path::new("_windows")));
    write(place.join("_windows/win64/cave.EXE"), FakeExe::gui().build()).unwrap();
    fs::rename(place.join("_windows"), place.join("_Windows")).unwrap();
    fs::rename(place.join("_Windows/win64"), place.join("_Windows/WIN64")).unwrap();
    assert_eq!(only(dir.path()).exe, Some(place.join("_Windows/WIN64/cave.EXE")));
}

#[test]
fn a_program_that_is_missing_a_link_or_elsewhere_is_not_believed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("games");
    let place = unclear(&root, "Dark Cave");
    let before = only(&root);
    write(dir.path().join("out/real.exe"), FakeExe::gui().build()).unwrap();
    symlink(dir.path().join("out/real.exe"), place.join("link.exe")).unwrap();
    symlink(dir.path().join("out"), place.join("folder")).unwrap();
    symlink(place.join("_windows"), place.join("inside")).unwrap();
    fs::create_dir(place.join("folder.exe")).unwrap();
    write(place.join("text.exe"), "not a program").unwrap();
    for path in [
        "gone.exe",
        "link.exe",
        "folder/real.exe",
        "inside/win64/Cave.exe",
        "folder.exe",
        "text.exe",
        "../out/real.exe",
        "north.exe/x.exe",
    ] {
        note(&place, "Dark Cave", ID, ID, Some((path, "", "")));
        let found = only(&root);
        assert_eq!(said(&found), said(&before), "{path}");
        assert_eq!(
            (found.detection.ranked[0].reasons.clone(), found.by_gog),
            (before.detection.ranked[0].reasons.clone(), None),
            "{path}"
        );
    }
}

#[test]
fn a_start_folder_has_to_be_a_folder_of_the_game() {
    let dir = tempfile::tempdir().unwrap();
    let place = unclear(dir.path(), "Dark Cave");
    symlink("/tmp", place.join("link")).unwrap();
    for (start, want) in [
        (".", Some("")),
        ("_windows", Some("_windows")),
        ("_windows/WIN64/", Some("_windows/win64")),
        ("", None),
        ("gone", None),
        ("link", None),
        ("north.exe", None),
        ("..", None),
        ("/tmp", None),
    ] {
        note(&place, "Dark Cave", ID, ID, Some(("north.exe", start, "")));
        let found = only(dir.path());
        assert_eq!(found.detection.verdict, Verdict::Sure, "{start}");
        assert_eq!(found.by_gog.unwrap().start.as_deref(), want.map(Path::new), "{start}");
    }
}

#[test]
fn arguments_are_passed_on_or_the_user_has_to_look() {
    let dir = tempfile::tempdir().unwrap();
    let place = dir.path().join("Old Cave");
    write(place.join("DOSBOX/DOSBox.exe"), FakeExe::gui().product("DOSBox").build()).unwrap();
    assert!(matches!(only(dir.path()).detection.verdict, Verdict::Check(_)));
    let task = |arguments| Some(("DOSBOX/DOSBox.exe", "DOSBOX", arguments));
    note(&place, "Old Cave", ID, ID, task("-conf \"..\\a b.conf\" -c exit"));
    let found = only(dir.path());
    assert_eq!(found.detection.verdict, Verdict::Sure);
    assert_eq!(found.by_gog.unwrap().arguments.as_deref(), Some("-conf '..\\a b.conf' -c exit"));

    note(&place, "Old Cave", ID, ID, task("-x %command%"));
    let found = only(dir.path());
    assert!(
        matches!(&found.detection.verdict, Verdict::Check(why) if why.contains("GOG")),
        "{:?}",
        found.detection.verdict
    );
    assert_eq!(found.by_gog.unwrap().arguments.as_deref(), Some(""));
}

#[test]
fn two_games_in_one_folder_are_nobodys_word() {
    let dir = tempfile::tempdir().unwrap();
    let place = unclear(dir.path(), "Dark Cave");
    let before = only(dir.path());
    note(&place, "Cave One", ID, ID, Some(("north.exe", "", "")));
    note(&place, "Cave Two", "1000000009", "1000000009", Some(("south.exe", "", "")));
    let found = only(dir.path());
    assert_eq!((said(&found), found.by_gog.is_none(), found.gog.len()), (said(&before), true, 2));
    // Only one of them can be started here.
    fs::remove_file(place.join("south.exe")).unwrap();
    assert_eq!(said(&only(dir.path())), ("Cave One".into(), Some(place.join("north.exe")), Verdict::Sure));
    // Only DLC, whose game is not here.
    fs::remove_file(place.join("goggame-1000000009.info")).unwrap();
    note(&place, "Cave One: Bats", ID, "5", Some(("north.exe", "", "")));
    let found = only(dir.path());
    assert_eq!((found.title.text.as_str(), found.by_gog), ("Dark Cave", None));
}

#[test]
fn only_ordinary_notes_of_a_sensible_size_and_number_are_read() {
    let dir = tempfile::tempdir().unwrap();
    let place = unclear(dir.path(), "Dark Cave");
    let text = gog_notes("Real", ID, ID, Some(("north.exe", "", "")));
    let info = place.join("goggame-1.info");
    let believed = || only(dir.path()).title.text == "Real";
    write(&info, &text).unwrap();
    assert!(believed());
    write(&info, format!("{text}{}", " ".repeat(1 << 20))).unwrap();
    assert!(!believed(), "too large");
    fs::remove_file(&info).unwrap();
    write(dir.path().join("real"), &text).unwrap();
    symlink(dir.path().join("real"), &info).unwrap();
    assert!(!believed(), "a link");
    fs::remove_file(&info).unwrap();
    write(place.join("data/goggame-1.info"), &text).unwrap();
    assert!(!believed(), "deeper down");
    for n in 0..100 {
        write(place.join(format!("goggame-0{n:03}.info")), "{").unwrap();
    }
    write(&info, &text).unwrap();
    assert!(!believed(), "the 101st");
    fs::remove_file(place.join("goggame-0000.info")).unwrap();
    assert!(believed(), "the 100th");
}

#[test]
fn the_named_program_is_found_among_and_below_very_many_files() {
    let dir = tempfile::tempdir().unwrap();
    let place = dir.path().join("Dark Cave");
    let deep = "z/1/2/3/4/5/6/7/8/cave.exe";
    write(place.join(deep), FakeExe::gui().build()).unwrap();
    for n in 0..210 {
        write(place.join(format!("a/tool{n}.exe")), FakeExe::gui().build()).unwrap();
    }
    for path in [deep, "a/tool99.exe"] {
        note(&place, "Dark Cave", ID, ID, Some((path, "", "")));
        let found = only(dir.path());
        assert_eq!(said(&found), ("Dark Cave".into(), Some(place.join(path)), Verdict::Sure));
        assert!(found.programs.contains(&place.join(path)));
    }
}

#[test]
fn a_folder_can_be_judged_under_another_name_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let place = dir.path().join(".machinecove-install-1");
    write(place.join("MoonQuest.exe"), FakeExe::gui().build()).unwrap();
    let found = judge(&place, "Moon Quest");
    assert_eq!(said(&found), ("Moon Quest".into(), Some(place.join("MoonQuest.exe")), Verdict::Sure));
    assert_eq!(found.place, place);
    note(&place, "The Moon Quest", ID, ID, Some(("MoonQuest.exe", "", "")));
    assert_eq!(judge(&place, "Moon Quest").title.text, "The Moon Quest");
}

/// It is what is left after an installer was deleted from a folder of its own.
#[test]
fn a_folder_that_was_just_emptied_is_not_copying() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir_all(dir.path().join("Dark Cave/extras")).unwrap();
    let verdict = || scan(&[dir.path().to_path_buf()], &ScanOptions::default())[0].games[0].detection.verdict.clone();
    assert_eq!(verdict(), Verdict::NoProgram);
    // The first file of a game that somebody copies need not be a program.
    write(dir.path().join("Dark Cave/extras/music.dat"), b"music").unwrap();
    assert!(matches!(verdict(), Verdict::StillCopying(_)));
}
