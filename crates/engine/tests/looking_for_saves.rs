#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::saves::{Kind, Place, Root};
use machinecove_engine::Result;
use machinecove_engine::saves::look::{Haul, Roots};
use machinecove_engine::saves::{Step, Watch};
use machinecove_engine::steam::Steam;
use machinecove_testkit::{FakePrefix, FakeSteam, write};
use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};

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
    game: PathBuf,
}

const ID: u32 = 7;

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Steam");
    FakeSteam::create(&root).unwrap();
    let prefix = FakePrefix::create(&root, ID).unwrap();
    let game = dir.path().join("Games/Ox");
    write(game.join("ox.exe"), "x").unwrap();
    World { steam: Steam::open(&root).unwrap(), prefix, game, dir }
}

impl World {
    fn roots(&self) -> Roots {
        Roots::find(&self.steam, ID, &self.game)
    }
    fn collect(&self, places: &[Place]) -> Result<Haul> {
        self.roots().open()?.collect(places, &Quiet)
    }
    fn candidates(&self) -> Vec<(Kind, String)> {
        let found = self.roots().open().unwrap().candidates(&Quiet).unwrap();
        found.into_iter().map(|p| (p.kind, p.path.replace("users/steamuser/", ""))).collect()
    }
}

fn proton(kind: Kind, path: &str) -> Place {
    Place { root: Root::Proton, path: format!("users/steamuser/{path}"), kind }
}

fn in_game(kind: Kind, path: &str) -> Place {
    Place { root: Root::Game, path: path.into(), kind }
}

fn names(haul: &Haul) -> Vec<&str> {
    haul.files.iter().map(|f| f.path.strip_prefix("users/steamuser/").unwrap_or(&f.path)).collect()
}

#[test]
fn the_files_of_overlapping_places_come_once() {
    let w = world();
    for file in ["Documents/Ox/a.sav", "Documents/Ox/deep/b.sav", "Documents/Ox/notes.txt", "Documents/Other/c.sav"] {
        w.prefix.save(file, "12345").unwrap();
    }
    fs::create_dir_all(w.prefix.drive.join("users/steamuser/Documents/Ox/empty")).unwrap();
    write(w.game.join("Saves/one.dat"), "1").unwrap();
    write(w.game.join("Saves/one.txt"), "1").unwrap();
    let haul = w
        .collect(&[
            proton(Kind::Folder, "Documents/OX"),
            proton(Kind::Pattern, "Documents/ox/*.sav"),
            in_game(Kind::Pattern, "saves/*.dat"),
        ])
        .unwrap();
    let all = ["Documents/Ox/a.sav", "Documents/Ox/deep/b.sav", "Documents/Ox/notes.txt", "Saves/one.dat"];
    assert_eq!(names(&haul), all);
    assert_eq!(haul.bytes(), 16);
    let folders: Vec<&str> = haul.folders.iter().map(|(_, f)| f.as_str()).collect();
    let user = "users/steamuser/Documents/Ox";
    assert_eq!(folders, [user, &format!("{user}/deep"), &format!("{user}/empty")]);
    assert!(haul.skipped.is_empty());
    assert_eq!(haul.files[0].root, Root::Proton);
    assert!(haul.newest().is_some());
}

#[test]
fn links_and_pipes_are_named_and_not_followed() {
    let w = world();
    write(w.dir.path().join("outside/secret.sav"), "x").unwrap();
    w.prefix.save("Documents/Ox/a.sav", "a").unwrap();
    let ox = w.prefix.drive.join("users/steamuser/Documents/Ox");
    symlink(w.dir.path().join("outside"), ox.join("folder")).unwrap();
    symlink(w.dir.path().join("outside/secret.sav"), ox.join("b.sav")).unwrap();
    symlink(".", ox.join("circle")).unwrap();
    assert!(std::process::Command::new("mkfifo").arg(ox.join("pipe")).status().unwrap().success());
    let haul = w.collect(&[proton(Kind::Folder, "Documents/Ox")]).unwrap();
    assert_eq!(names(&haul), ["Documents/Ox/a.sav"]);
    let skipped: Vec<&str> = haul.skipped.iter().map(|(_, s)| s.rsplit('/').next().unwrap()).collect();
    assert_eq!(skipped, ["b.sav", "circle", "folder", "pipe"]);

    // The place itself, and the way to it.
    symlink(w.dir.path().join("outside"), w.prefix.drive.join("users/steamuser/Saved Games/Ox")).unwrap();
    for path in ["Saved Games/Ox", "Saved Games/Ox/deep"] {
        let haul = w.collect(&[proton(Kind::Folder, path)]).unwrap();
        assert!(haul.files.is_empty() && haul.skipped.len() == 1, "{path}");
    }
}

#[test]
fn proton_data_on_another_drive_is_found_through_its_link() {
    let w = world();
    w.prefix.save("Documents/Ox/a.sav", "a").unwrap();
    let (compat, moved) = (w.steam.root.join("steamapps/compatdata"), w.dir.path().join("card"));
    fs::rename(&compat, &moved).unwrap();
    symlink(&moved, &compat).unwrap();
    assert_eq!(names(&w.collect(&[proton(Kind::Folder, "Documents/Ox")]).unwrap()), ["Documents/Ox/a.sav"]);
}

#[test]
fn a_folder_that_cannot_be_read_is_an_error_with_its_name() {
    let w = world();
    w.prefix.save("Documents/Ox/closed/a.sav", "a").unwrap();
    let closed = w.prefix.drive.join("users/steamuser/Documents/Ox/closed");
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_dir(&closed).is_ok();
    let result = w.collect(&[proton(Kind::Folder, "Documents/Ox")]);
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    // The administrator can read everything.
    if !readable {
        assert!(result.unwrap_err().to_string().contains("Ox/closed"));
    }
}

#[test]
fn unfinished_restores_never_count() {
    let w = world();
    write(w.game.join(".machinecove-restore-1/out/1"), "x").unwrap();
    write(w.prefix.drive.join(".machinecove-restore-1/out/1"), "x").unwrap();
    assert_eq!(names(&w.collect(&[in_game(Kind::Folder, "")]).unwrap()), ["ox.exe"]);
}

#[test]
fn missing_roots_are_known_as_missing() {
    let w = world();
    let loose = Roots::find(&w.steam, 99, &w.game.join("ox.exe"));
    assert_eq!((loose.proton, loose.game), (None, None), "a program without a folder of its own");
    assert!(w.collect(&[proton(Kind::Folder, "Documents/None")]).unwrap().files.is_empty());
    let none = Roots { proton: None, game: None };
    assert!(none.open().unwrap().collect(&[in_game(Kind::Folder, "")], &Quiet).unwrap().files.is_empty());
    let gone = Roots { proton: None, game: Some(Path::new("/nowhere/ox").into()) };
    assert!(gone.open().is_err());
}

#[test]
fn what_wine_made_itself_is_no_candidate() {
    assert!(world().candidates().is_empty(), "{:?}", world().candidates());
}

#[test]
fn folders_a_game_wrote_are_candidates() {
    let w = world();
    for file in [
        "AppData/LocalLow/Studio/Ox/save.dat",
        "AppData/LocalLow/Studio/Oxen/save.dat",
        "AppData/Roaming/OxGame/save.dat",
        "AppData/Local/Mixed/log.txt",
        "AppData/Local/Mixed/deep/save.dat",
        "Documents/My Games/Ox/save.dat",
        "Documents/desktop.ini",
        "Saved Games/ox.sav",
    ] {
        w.prefix.save(file, "x").unwrap();
    }
    fs::create_dir_all(w.prefix.drive.join("users/steamuser/AppData/Local/Nothing/inside")).unwrap();
    write(w.prefix.drive.join("ProgramData/Ox/save.dat"), "x").unwrap();
    let folder = |p: &str| (Kind::Folder, p.to_string());
    assert_eq!(
        w.candidates(),
        [
            folder("AppData/Roaming/OxGame"),
            folder("AppData/Local/Mixed"),
            folder("AppData/LocalLow/Studio/Ox"),
            folder("AppData/LocalLow/Studio/Oxen"),
            folder("Documents/My Games/Ox"),
            (Kind::Loose, "Saved Games".into()),
            folder("ProgramData/Ox"),
        ]
    );
}

#[test]
fn looking_can_be_stopped() {
    struct Stop;
    impl Watch for Stop {
        fn step(&self, _: Step) -> Result<()> {
            Err(machinecove_engine::Error::new("stopped"))
        }
    }
    let w = world();
    let e = w.roots().open().unwrap().collect(&[in_game(Kind::Folder, "")], &Stop).unwrap_err();
    assert_eq!(e.0, "stopped");
}

#[test]
fn shared_folders_are_known_in_any_letter_case() {
    let w = world();
    w.prefix.save("Documents/my games/Ox/a.sav", "a").unwrap();
    assert_eq!(w.candidates(), [(Kind::Folder, "Documents/my games/Ox".to_string())]);
}
