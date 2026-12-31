//! Which language Steam itself is used in.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_engine::steam::Steam;
use machinecove_testkit::{self as kit, FakeSteam};
use std::path::Path;

fn registry(language: &str) -> String {
    let mut text = language.to_string();
    for name in ["Steam", "Valve", "Software", "HKCU", "Registry"] {
        text = format!("\"{name}\"\n{{\n{text}\n}}\n");
    }
    text
}

fn language(home: &Path, root: &str) -> Option<String> {
    let steam = home.join(root);
    FakeSteam::create(&steam).unwrap();
    Steam::open(&steam).unwrap().language()
}

#[test]
fn it_is_found_for_every_place_steam_can_be_in() {
    for (root, registry_at) in [
        (".local/share/Steam", ".steam/registry.vdf"),
        (".steam/steam", ".steam/registry.vdf"),
        (".var/app/com.valvesoftware.Steam/.local/share/Steam", ".var/app/com.valvesoftware.Steam/.steam/registry.vdf"),
    ] {
        let home = tempfile::tempdir().unwrap();
        kit::write(home.path().join(registry_at), registry("\"language\"\t\t\"brazilian\"")).unwrap();
        assert_eq!(language(home.path(), root).as_deref(), Some("brazilian"), "{root}");
    }
}

#[test]
fn one_steam_does_not_answer_for_another() {
    let home = tempfile::tempdir().unwrap();
    kit::write(home.path().join(".steam/registry.vdf"), registry("\"language\" \"german\"")).unwrap();
    assert_eq!(language(home.path(), ".var/app/com.valvesoftware.Steam/.local/share/Steam"), None);
}

#[test]
fn without_a_clear_answer_there_is_none() {
    for text in ["", "\"Registry\" {", &registry(""), &registry("\"language\" \"\""), &registry("\"language\" { }")] {
        let home = tempfile::tempdir().unwrap();
        assert_eq!(language(home.path(), ".local/share/Steam"), None);
        kit::write(home.path().join(".steam/registry.vdf"), text).unwrap();
        assert_eq!(language(home.path(), ".local/share/Steam"), None, "{text}");
    }
}
