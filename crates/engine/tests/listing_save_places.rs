//! The list of save places: what is read from it, and that it is only fetched whole or not at all.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::saves::{Fit, Kind, Place, Root, fitting};
use machinecove_engine::Result;
use machinecove_engine::saves::list::{self, ADDRESS, List};
use machinecove_engine::web::{Download, Web};
use std::cell::RefCell;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const SAMPLE: &str = r#"---
"1$ Ride":
  registry:
    HKEY_CURRENT_USER/Software/1$ Ride:
      tags:
        - config
        - save
  steam:
    id: 508290
Captain:
  cloud:
    steam: true
  files:
    "<base>/Saves/*.sav":
      tags:
        - save
    "<home>/.config/Captain":
      tags: [save]
      when:
        - os: linux
    "<winAppData>/Captain":
      tags:
        - config
        - save
      when:
        - os: linux
          store: gog
        - os: windows
    "<winDocuments>/Captain":
      tags:
        - save
      when:
        - store: steam
    "<winDocuments>/Captain Settings":
      tags:
        - config
    "<winDir>/Captain":
      tags:
        - save
  installDir:
    Captain: {}
  launch:
    "<base>/Captain.exe":
      - when:
          - os: windows
            deep: [[1, {a: [b]}], 2]
  registry:
    HKEY_CURRENT_USER/Software/Captain:
      tags:
        - config
  steam:
    id: 12
Empty: {}
Only Settings:
  files:
    "<winAppData>/Only Settings":
      tags:
        - config
"#;

fn place(root: Root, path: &str) -> Place {
    Place { root, path: path.into(), kind: Kind::Pattern }
}

#[test]
fn only_windows_saves_are_kept() {
    let list = list::trim(SAMPLE).unwrap();
    let titles: Vec<&str> = list.iter().map(|l| l.title.as_str()).collect();
    assert_eq!(titles, ["1$ Ride", "Captain"]);
    assert_eq!((list[0].steam, list[0].registry, list[0].places.len()), (Some(508290), true, 0));
    assert_eq!((list[1].steam, list[1].registry), (Some(12), false));
    assert_eq!(
        list[1].places,
        [
            place(Root::Game, "Saves/*.sav"),
            place(Root::Proton, "users/steamuser/AppData/Roaming/Captain"),
            place(Root::Proton, "users/steamuser/Documents/Captain"),
        ]
    );
}

#[test]
fn what_is_not_such_a_list_is_an_error() {
    for bad in [
        "",
        "404: Not Found",
        "- a\n- b\n",
        "Captain: text\n",
        "Captain:\n  files: [a]\n",
        "Captain:\n  files:\n    \"<base>/x\": [save]\n",
        "Captain: &a {}\nOther: *a\n",
        "Captain:\n  files:\n    \"<base>/x",
        "[a]: {}\n",
    ] {
        assert!(list::trim(bad).is_err(), "{bad}");
    }
    let deep = format!("Captain: {}", "[".repeat(100_000));
    assert!(list::trim(&deep).is_err());
}

struct Pretend(Option<Vec<u8>>, RefCell<Vec<(String, u64)>>);

impl Download for Pretend {
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        self.1.borrow_mut().push((url.into(), limit));
        Ok(self.0.clone())
    }
}

fn pretend(bytes: impl Into<Vec<u8>>) -> Pretend {
    Pretend(Some(bytes.into()), RefCell::default())
}

fn long() -> String {
    let more = (0..1500).map(|i| {
        format!(
            "Game {i}:\n  files:\n    \"<winAppData>/Game {i}\":\n      tags:\n        - save\n  steam:\n    id: 9{i}\n"
        )
    });
    std::iter::once(SAMPLE.to_string()).chain(more).collect()
}

fn now() -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_798_718_400)
}

#[test]
fn a_list_is_fetched_trimmed_and_found_again() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(List::load(dir.path()).unwrap(), None);
    let web = pretend(long());
    let list = list::fetch(&web, dir.path(), now()).unwrap();
    assert_eq!(*web.1.borrow(), [(ADDRESS.to_string(), 40 * 1024 * 1024)]);
    assert_eq!((list.games.len(), list.time()), (1502, now()));
    assert_eq!(List::load(dir.path()).unwrap().as_ref(), Some(&list));
    assert!(matches!(fitting(&list.games, "Something", Some(12)), Fit::One(l) if l.title == "Captain"));
    list::forget(dir.path()).unwrap();
    list::forget(dir.path()).unwrap();
    assert_eq!(List::load(dir.path()).unwrap(), None);
}

#[test]
fn a_bad_download_leaves_the_old_list() {
    let dir = tempfile::tempdir().unwrap();
    let old = list::fetch(&pretend(long()), dir.path(), now()).unwrap();
    let mut cut = long();
    cut.truncate(cut.len() - 40);
    let huge = vec![b' '; 40 * 1024 * 1024 + 1];
    for bad in [Vec::new(), SAMPLE.into(), cut.into_bytes(), vec![0xff; 100], huge] {
        assert!(list::fetch(&pretend(bad), dir.path(), now()).is_err());
    }
    assert!(list::fetch(&Pretend(None, RefCell::default()), dir.path(), now()).is_err());
    assert_eq!(List::load(dir.path()).unwrap(), Some(old));
}

#[test]
fn a_damaged_list_is_an_error_and_can_be_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("save-list.json"), "{").unwrap();
    assert!(List::load(dir.path()).is_err());
    list::fetch(&pretend(long()), dir.path(), now()).unwrap();
    assert!(List::load(dir.path()).unwrap().is_some());
}

#[test]
fn it_comes_from_one_site_only() {
    let e = list::web().get("https://example.com/manifest.yaml", 10).unwrap_err().to_string();
    assert!(e.contains("address"), "{e}");
}

/// The test program starts itself again, because surroundings cannot be changed safely while tests run.
#[test]
fn nothing_is_fetched_while_offline() {
    if std::env::var_os("MACHINECOVE_OFFLINE").is_some() {
        for web in [list::web(), Web::only(&["https://example.com/"])] {
            let e = web.get(ADDRESS, 10).unwrap_err().to_string();
            assert!(e.contains("MACHINECOVE_OFFLINE"), "{e}");
        }
        return;
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "nothing_is_fetched_while_offline"])
        .env("MACHINECOVE_OFFLINE", "1")
        .status();
    assert!(status.unwrap().success());
}
