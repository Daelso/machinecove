#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_testkit::{self as kit, FakeExe, FakeSteam, write};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

struct Demo {
    dir: tempfile::TempDir,
}

impl Demo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        kit::ffrs(&dir.path().join("Games")).unwrap();
        write(dir.path().join("Games/Collection/alpha.exe"), FakeExe::gui().build()).unwrap();
        write(dir.path().join("Games/Collection/beta.exe"), FakeExe::gui().build()).unwrap();
        FakeSteam::create(&dir.path().join("home/.local/share/Steam")).unwrap();
        Self { dir }
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_machinecove"))
            .args(args)
            .current_dir(self.dir.path())
            .env("HOME", self.dir.path().join("home"))
            .env_remove("XDG_DATA_HOME")
            .output()
            .unwrap()
    }

    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    #[track_caller]
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success());
        String::from_utf8(out.stderr).unwrap()
    }
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime)> {
    let mut all = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                stack.push(e.path());
            }
            all.insert(e.path(), (m.len(), m.modified().unwrap()));
        }
    }
    all
}

#[test]
fn scan_lists_games_and_explains_on_request() {
    let demo = Demo::new();
    let out = demo.ok(&["scan", "Games", "--settle", "0"]);
    let line = out.lines().find(|l| l.contains("FINAL FANTASY RESONANCE")).unwrap();
    assert!(line.contains("FFRS.exe") && line.trim_start().starts_with("ready"), "{out}");
    assert!(out.lines().any(|l| l.contains("Collection") && l.trim_start().starts_with("check")), "{out}");
    assert!(!out.contains("Unreal"));
    assert!(demo.ok(&["scan", "Games", "--settle", "0", "--explain"]).contains("Unreal's starter program"));
}

#[test]
fn dry_run_says_what_would_change_and_writes_nothing() {
    let demo = Demo::new();
    let before = snapshot(demo.dir.path());
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0"]);
    for part in [
        "nothing has been changed",
        "Captain",
        "FINAL FANTASY RESONANCE",
        "FFRS.exe",
        "Proton Experimental",
        "shortcuts.vdf",
        "config.vdf",
    ] {
        assert!(out.contains(part), "missing {part:?} in:\n{out}");
    }
    assert_eq!(snapshot(demo.dir.path()), before);
}

#[test]
fn an_account_can_be_picked_by_name() {
    let demo = Demo::new();
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--user", "other player"]);
    assert!(out.contains("Other Player (11111)"), "{out}");
    assert!(demo.fails(&["apply", "Games", "--dry-run", "--user", "nobody"]).contains("Captain"));
}

#[test]
fn a_missing_proton_version_comes_with_instructions() {
    let demo = Demo::new();
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--proton", "proton-stable"]);
    assert!(out.contains("Proton 11.0 is not installed"), "{out}");
}

#[test]
fn a_real_apply_is_refused_for_now() {
    let demo = Demo::new();
    let before = snapshot(demo.dir.path());
    assert!(demo.fails(&["apply", "Games"]).contains("--dry-run"));
    assert_eq!(snapshot(demo.dir.path()), before);
}

#[test]
fn no_steam_and_no_folder_are_plain_errors() {
    let demo = Demo::new();
    assert!(demo.fails(&["scan", "Nowhere"]).contains("Nowhere"));
    assert!(demo.fails(&["apply", "Games", "--dry-run", "--steam-root", "Games"]).contains("no Steam installation"));
}

#[test]
fn file_names_cannot_send_codes_to_the_terminal() {
    let demo = Demo::new();
    let games = demo.dir.path().join("Games");
    write(
        games.join("Bad\u{1b}[2J\u{202e}Name/ga\u{1b}]0;x\u{7}me.exe"),
        FakeExe::gui().product("Q\u{1b}[31m Quest").build(),
    )
    .unwrap();
    write(games.join("Copying/a\u{1b}[2J.pak.filepart"), "x").unwrap();
    let mut out = demo.ok(&["scan", "Games", "--settle", "0", "--explain"]);
    out += &demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--include-uncertain"]);
    out += &demo.fails(&["scan", "No\u{1b}[2Jwhere"]);
    assert!(!out.chars().any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'), "{out:?}");
}
