//! The order of what is done to the drive. After a power cut, a game may only be there if all of it is, and an installer
//! may only be gone if its game is there.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use super::read::{Memory, read};
use super::{Done, Installs, Order, Step, Watch};
use crate::{Error, Result, journal};
use machinecove_core::gog::{Bits, Wants};
use machinecove_testkit::FakeExe;
use machinecove_testkit::setup::FakeSetup;
use std::fs;
use std::time::{Duration, SystemTime};

struct FailAt(Option<Step>);

impl Watch for FailAt {
    fn step(&self, step: Step) -> Result<()> {
        if self.0 == Some(step) { Err(Error::new("a pretend failure")) } else { Ok(()) }
    }
}

/// Installs a small game that comes in two files, and says what was done.
fn install(delete_installers: bool, fail_at: Option<Step>) -> (Result<Done>, Vec<String>) {
    let dir = tempfile::tempdir().unwrap();
    let (data, games) = (dir.path().join("data"), dir.path().join("Games"));
    fs::create_dir(&games).unwrap();
    let setup = FakeSetup::gog("1", "Dark Cave").file("play.exe", &FakeExe::gui().build()).in_slices(1_000_000);
    let exe = setup.write(dir.path(), "setup").unwrap();
    let setup = read(&exe, Duration::ZERO, &Memory::default()).unwrap();
    let wants = Wants { language: "en-US".into(), bits: Bits::B64 };
    let order = Order { setups: vec![setup], root: games, wants, delete_installers };
    let installs = Installs { data: &data, folders: &[], free: &|_| Ok(u64::MAX), now: &SystemTime::now };
    journal::take();
    let done = installs.install(&order, &FailAt(fail_at));
    (done, journal::take())
}

/// A record is only written once both its folder and the one around that are on the disk.
fn record(state: &str) -> Vec<String> {
    let sync = "sync the folder of a record";
    vec![format!("record {state}"), sync.into(), sync.into()]
}

fn steps(all: &[&str]) -> Vec<String> {
    all.iter().map(|step| step.to_string()).collect()
}

#[test]
fn a_game_is_on_the_drive_before_it_counts_and_before_its_installer_goes() {
    let (done, journal) = install(true, None);
    assert_eq!(done.unwrap().deleted.len(), 2);
    let expected = [
        record("Working"),
        steps(&["sync", "read back play.exe", "read back goggame-1.info"]),
        record("Placing"),
        steps(&["rename", "sync"]),
        record("Finished"),
        record("Clearing"),
        steps(&["delete setup-1.bin", "delete setup.exe", "sync", "sync"]),
        record("Finished"),
    ];
    assert_eq!(journal, expected.concat());
}

#[test]
fn an_installer_that_stays_changes_nothing_else_about_the_order() {
    let (done, journal) = install(false, None);
    done.unwrap();
    let expected =
        [record("Working"), steps(&["sync"]), record("Placing"), steps(&["rename", "sync"]), record("Finished")];
    assert_eq!(journal, expected.concat());
}

#[test]
fn a_work_folder_is_gone_from_the_drive_before_its_record() {
    let (done, journal) = install(true, Some(Step::Writing));
    done.unwrap_err();
    let expected = [record("Working"), steps(&["remove the work folder", "sync", "sync the folder of a record"])];
    assert_eq!(journal, expected.concat());
}
