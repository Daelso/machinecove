#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::detect::Verdict;
use machinecove_engine::scan::{Found, ScanOptions, scan};
use machinecove_testkit::{self as kit, FakeExe, write};
use std::path::Path;
use std::time::{Duration, Instant};

fn settled() -> ScanOptions {
    ScanOptions { settle: Duration::ZERO }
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
    let fresh = scan(&[dir.path().to_path_buf()], &ScanOptions { settle: Duration::from_secs(60) });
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
