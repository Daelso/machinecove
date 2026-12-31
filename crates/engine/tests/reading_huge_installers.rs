//! Small installers can list a huge number of things. Reading one must not take the memory of a running game.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_engine::installs::read::{Memory, read};
use machinecove_testkit::setup::{Built, FakeEntry, FakeSetup};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const EXE: &str = "MACHINECOVE_TEST_INSTALLER";
const MOST_MEGABYTES: u64 = 200;
/// The largest window that the headers can ask for.
const GIGABYTE: u32 = 1 << 30;

fn game() -> FakeSetup {
    FakeSetup::gog("1", "A Pretend Game").headers_in_lzma(GIGABYTE)
}

/// Not a test of its own: this is the program that the test below starts, so that nothing else is counted.
#[test]
fn child() {
    let Ok(exe) = std::env::var(EXE) else { return };
    let result = read(Path::new(&exe), Duration::ZERO, &Memory::default());
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let most = status.lines().find_map(|line| line.strip_prefix("VmHWM:")).unwrap();
    let kilobytes: u64 = most.trim().trim_end_matches(" kB").parse().unwrap();
    let result = result.map_or_else(|refusal| refusal.to_string(), |setup| format!("read {}", setup.notes.is_some()));
    println!("\nresult {} {result}", kilobytes / 1000);
}

/// Reads it in a process of its own. Returns the megabytes that took, and what came out.
fn reading(setup: &Built) -> (u64, String) {
    let folder = tempfile::tempdir().unwrap();
    let exe = setup.write(folder.path(), "setup").unwrap();
    let this = std::env::current_exe().unwrap();
    let output = Command::new(this).args(["child", "--exact", "--nocapture"]).env(EXE, exe).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let line = text.lines().find_map(|line| line.strip_prefix("result ")).unwrap_or_else(|| panic!("{text}"));
    let (megabytes, result) = line.split_once(' ').unwrap();
    (megabytes.parse().unwrap(), result.to_string())
}

#[track_caller]
fn check(setup: &FakeSetup, expected: &str) {
    check_built(&setup.build(), expected);
}

#[track_caller]
fn check_built(setup: &Built, expected: &str) {
    let (megabytes, result) = reading(setup);
    println!("{megabytes} MB: {result}");
    assert!(result.contains(expected), "{result}");
    assert!(megabytes < MOST_MEGABYTES, "{megabytes} MB");
}

#[test]
fn very_many_files() {
    let files = (0..95_000).map(|n| FakeEntry::new(&format!("{{app}}/{n:x}"), b""));
    check(&files.fold(game().info(""), FakeSetup::entry), "read");
}

#[test]
fn more_files_than_are_accepted() {
    let files = (0..200_000).map(|_| FakeEntry::new("{tmp}/a", b""));
    check(&files.fold(game(), FakeSetup::entry), "too much memory");
}

/// Names take twice as much while they are read, and more again once they are kept.
#[test]
fn very_long_names() {
    let part = "\u{4e00}".repeat(80);
    let name = |n: usize| format!("{{app}}/{n:x}/{part}/{part}/{part}/{part}/{part}/{part}/{part}");
    let setup = |count| (0..count).map(|n| FakeEntry::new(&name(n), b"")).fold(game().info(""), FakeSetup::entry);
    check(&setup(10_000), "read");
    check(&setup(14_000), "too many files");
}

/// The unpacker keeps all that came before the notes, while the lists are in memory.
#[test]
fn notes_behind_much_else() {
    let zeros = FakeEntry::new("{app}/zeros", &vec![0; 63_000_000]);
    let start = game().in_one_chunk().chunks_in_lzma2(GIGABYTE).entry(zeros);
    let files = (0..90_000).map(|_| FakeEntry::new("{tmp}/a", b""));
    check(&files.fold(start, FakeSetup::entry), "read true");
}

/// The outer part of the `.exe` says how many tables it has. Windows knows 16.
#[test]
fn a_program_with_impossibly_many_tables() {
    let mut setup = game().build();
    let number = |at: usize| u32::from_le_bytes(setup.exe[at..at + 4].try_into().unwrap()) as usize;
    let optional = number(0x3c) + 24;
    let count = optional + if setup.exe[optional..optional + 2] == [0x0b, 0x02] { 108 } else { 92 };
    assert_eq!(number(count), 16);
    // Enough to be noticed here, and not enough to be a danger. The largest number would take 32 GB.
    setup.exe[count..count + 4].copy_from_slice(&40_000_000_u32.to_le_bytes());
    check_built(&setup, "not from GOG");
}
