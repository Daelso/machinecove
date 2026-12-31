#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::title::{Source, choose, clean_folder_name, from_gog, meaningful_product};

#[test]
fn folder_names_are_cleaned() {
    for (raw, want) in [
        ("FINAL FANTASY RESONANCE", "FINAL FANTASY RESONANCE"),
        ("Hollow Knight", "Hollow Knight"),
        ("Hollow.Knight.v1.5.78.11833", "Hollow Knight"),
        ("Hollow_Knight_1.5.78", "Hollow Knight"),
        ("hollow-knight-win64", "Hollow Knight"),
        ("HollowKnight", "Hollow Knight"),
        ("Portal2", "Portal 2"),
        ("Some.Game.Deluxe.Edition.v1.2-GROUP", "Some Game Deluxe Edition"),
        ("Celeste [GOG] (v1.4.0.0)", "Celeste"),
        ("Undertale (Windows) (DRM-Free)", "Undertale"),
        ("Fallout 1.5 Resurrection", "Fallout 1.5 Resurrection"),
        ("Half-Life 2", "Half-Life 2"),
        ("Marvels.Spider-Man", "Marvels Spider-Man"),
        ("Factory Game Build 21456", "Factory Game"),
        ("1000xRESIST", "1000xRESIST"),
        ("2048", "2048"),
        ("v1.0", "v1.0"),
        ("Ōkami HD", "Ōkami HD"),
        ("東方紅魔郷", "東方紅魔郷"),
        ("Game (Director's Cut)", "Game (Director's Cut)"),
        ("Dolphin-x64", "Dolphin"),
        ("MoonQuest-Win64", "Moon Quest"),
        ("Moon Quest MULTi12", "Moon Quest"),
        ("Windows 95 Tycoon", "Windows 95 Tycoon"),
    ] {
        assert_eq!(clean_folder_name(raw), want, "from {raw:?}");
    }
}

#[test]
fn engine_and_placeholder_names_are_not_titles() {
    for bad in [
        "",
        " ",
        "UnrealEngine",
        "Unreal Engine",
        "BootstrapPackagedGame",
        "Godot Engine",
        "Electron",
        "nwjs",
        "Game",
        "Setup",
        "RPG Maker MV",
        "TODO: <Product name>",
        "Microsoft® Windows® Operating System",
        "Game.exe",
        "1.0.0",
        "QuickSFV",
    ] {
        assert_eq!(meaningful_product(bad), None, "{bad:?}");
    }
    assert_eq!(meaningful_product(" Hollow  Knight™ ").as_deref(), Some("Hollow Knight"));
}

#[test]
fn the_games_own_name_wins_when_it_fits() {
    let t = choose("FFRS", Some("FINAL FANTASY RESONANCE"));
    assert_eq!((t.text.as_str(), t.source, t.doubt.is_none()), ("FINAL FANTASY RESONANCE", Source::Product, true));
    let t = choose("Some.Game.v1.2-GROUP", Some("Some Game"));
    assert_eq!((t.text.as_str(), t.source), ("Some Game", Source::Product));
}

#[test]
fn a_better_spelled_folder_beats_a_squashed_product_name() {
    let t = choose("Hollow Knight", Some("HollowKnight"));
    assert_eq!((t.text.as_str(), t.source), ("Hollow Knight", Source::Folder));
}

#[test]
fn a_code_name_loses_to_the_folder_and_raises_doubt() {
    let t = choose("Star Harbour", Some("Helios"));
    assert_eq!((t.text.as_str(), t.source), ("Star Harbour", Source::Folder));
    assert!(t.doubt.is_some());
}

#[test]
fn no_product_name_means_the_folder_name() {
    assert_eq!(choose("Old_Disc_Game", Some("UnrealEngine")).text, "Old Disc Game");
    assert_eq!(choose("Old_Disc_Game", None).text, "Old Disc Game");
}

#[test]
fn hidden_control_characters_never_reach_a_title() {
    let nasty = "Moon\u{1b}[2J\u{202e} Quest\nDeluxe\u{7}";
    for title in [choose("Moon Quest", Some(nasty)).text, clean_folder_name(nasty), clean_folder_name("\u{1b}")] {
        assert!(!title.chars().any(|c| c.is_control() || c == '\u{202e}'), "{title:?}");
    }
    // Joining marks that real scripts and emoji need are kept.
    assert_eq!(clean_folder_name("\u{645}\u{6cc}\u{200c}\u{62e} Game"), "\u{645}\u{6cc}\u{200c}\u{62e} Game");
}

#[test]
fn gogs_name_for_a_game_is_its_title() {
    let title = from_gog("Dark Cave: The Return").unwrap();
    assert_eq!((title.text.as_str(), title.source, title.doubt), ("Dark Cave: The Return", Source::Gog, None));
    assert_eq!(from_gog(""), None);
}
