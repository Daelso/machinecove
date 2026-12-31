#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::detect::{Detection, ExeFacts, FolderFacts, Program, Verdict, detect};
use machinecove_core::pe::{PeInfo, Subsystem};

fn exe(path: &str, mb: u64, strings: &[(&str, &str)]) -> ExeFacts {
    ExeFacts {
        path: path.into(),
        size: mb * 1_000_000 + 1,
        program: Program::Windows(PeInfo {
            subsystem: Subsystem::Gui,
            is_dll: false,
            strings: strings.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        }),
    }
}

fn folder(name: &str, exes: Vec<ExeFacts>, other: &[&str]) -> Detection {
    detect(&FolderFacts {
        name: name.into(),
        exes,
        other: other.iter().map(|s| s.to_string()).collect(),
        unfinished: None,
        incomplete_listing: false,
        named: None,
    })
}

fn best(d: &Detection) -> &str {
    d.ranked.first().map(|r| r.path.as_str()).unwrap_or("")
}

#[track_caller]
fn sure(d: &Detection, path: &str) {
    assert_eq!(best(d), path, "{d:#?}");
    assert_eq!(d.verdict, Verdict::Sure, "{d:#?}");
}

#[test]
fn unreal_starter_beats_the_huge_shipping_binary() {
    let p = ("ProductName", "FINAL FANTASY RESONANCE");
    let d = folder(
        "FINAL FANTASY RESONANCE",
        vec![
            exe("FFRS/Binaries/Win64/FFRS-Win64-Shipping.exe", 495, &[p]),
            exe("_Redist/QuickSFV.EXE", 0, &[]),
            exe("_Redist/dxwebsetup.exe", 0, &[]),
            exe("unins000.exe", 3, &[]),
            exe("FFRS.exe", 1, &[p, ("OriginalFilename", "BootstrapPackagedGame-Win64-Shipping.exe")]),
        ],
        &["Engine", "FFRS"],
    );
    sure(&d, "FFRS.exe");
    let why = d.ranked[0].reasons.iter().map(|r| r.text.as_str()).collect::<Vec<_>>().join("\n");
    assert!(why.contains("Unreal"), "{why}");
}

#[test]
fn a_shipping_binary_with_no_starter_is_the_game() {
    let d = folder(
        "Moon Quest",
        vec![
            exe("MoonQuest/Binaries/Win64/MoonQuest-Win64-Shipping.exe", 90, &[]),
            exe("Engine/Extras/Redist/en-us/UEPrereqSetup_x64.exe", 40, &[]),
        ],
        &["Engine", "MoonQuest"],
    );
    sure(&d, "MoonQuest/Binaries/Win64/MoonQuest-Win64-Shipping.exe");
}

#[test]
fn unity_godot_and_other_engines() {
    sure(
        &folder(
            "Hollow Knight",
            vec![exe("hk.exe", 1, &[]), exe("UnityCrashHandler64.exe", 1, &[])],
            &["UnityPlayer.dll", "hk_Data"],
        ),
        "hk.exe",
    );
    sure(&folder("Tiny Farm", vec![exe("tf.exe", 60, &[]), exe("tf.console.exe", 1, &[])], &["tf.pck"]), "tf.exe");
    sure(&folder("Under", vec![exe("under.exe", 5, &[])], &["data.win"]), "under.exe");
    sure(
        &folder(
            "Old RPG",
            vec![exe("Game.exe", 1, &[]), exe("notification_helper.exe", 1, &[])],
            &["www", "package.json"],
        ),
        "Game.exe",
    );
    sure(
        &folder(
            "Novel",
            vec![exe("novel.exe", 1, &[]), exe("lib/py3-windows-x86_64/pythonw.exe", 1, &[])],
            &["renpy", "game"],
        ),
        "novel.exe",
    );
}

#[test]
fn helper_programs_lose_to_the_game() {
    let d = folder(
        "Star Harbour",
        vec![
            exe("Config.exe", 1, &[]),
            exe("StarHarbour.exe", 20, &[]),
            exe("updater.exe", 90, &[]),
            exe("dedicated_server.exe", 90, &[]),
            exe("tools/LevelEditor.exe", 90, &[]),
        ],
        &[],
    );
    sure(&d, "StarHarbour.exe");
}

#[test]
fn a_game_whose_name_sounds_like_a_helper_still_wins() {
    sure(&folder("Crash Bandits", vec![exe("CrashBandits.exe", 9, &[])], &[]), "CrashBandits.exe");
    sure(
        &folder("Server Tycoon", vec![exe("Server Tycoon.exe", 9, &[]), exe("unins000.exe", 1, &[])], &[]),
        "Server Tycoon.exe",
    );
}

#[test]
fn only_an_installer_means_needs_installing() {
    for name in ["setup.exe", "setup_moon_quest_1.0.exe", "Install Moon Quest.exe", "autorun.exe"] {
        assert_eq!(
            folder("Moon Quest", vec![exe(name, 900, &[]), exe("redist/vcredist_x64.exe", 9, &[])], &["setup-1.bin"])
                .verdict,
            Verdict::NeedsInstalling,
            "{name}"
        );
    }
    let by_info = exe("moonquest.exe", 900, &[("Comments", "This installation was built with Inno Setup.")]);
    assert_eq!(folder("Moon Quest", vec![by_info], &[]).verdict, Verdict::NeedsInstalling);
}

#[test]
fn close_calls_ask_the_user() {
    let d = folder("Collection", vec![exe("alpha.exe", 9, &[]), exe("beta.exe", 9, &[])], &[]);
    assert!(matches!(d.verdict, Verdict::Check(_)), "{d:#?}");
    assert_eq!(d.ranked.len(), 2);
}

#[test]
fn unfinished_copies_wait() {
    let mut f = FolderFacts {
        name: "Moon Quest".into(),
        exes: vec![exe("MoonQuest.exe", 9, &[])],
        other: vec![],
        unfinished: None,
        incomplete_listing: false,
        named: None,
    };
    f.unfinished = Some("data.pak.filepart".into());
    assert!(matches!(detect(&f).verdict, Verdict::StillCopying(_)));
}

#[test]
fn emulators_and_recomps_are_skipped() {
    for (name, path, other) in [
        ("Dolphin", "Dolphin.exe", ""),
        ("rpcs3-v0.0.30", "rpcs3.exe", ""),
        ("RetroArch-Win64", "retroarch.exe", ""),
        ("Unleashed", "UnleashedRecomp.exe", ""),
        ("Zelda64Recompiled-v1.2", "Zelda64Recompiled.exe", ""),
        ("Ship", "soh.exe", "soh.otr"),
    ] {
        let d = folder(name, vec![exe(path, 9, &[])], &[other]);
        assert!(matches!(d.verdict, Verdict::Skipped(_)), "{name}: {d:#?}");
    }
}

#[test]
fn a_game_that_bundles_an_emulator_is_not_skipped() {
    sure(
        &folder("Retro Classics", vec![exe("RetroClassics.exe", 9, &[]), exe("emu/retroarch.exe", 9, &[])], &[]),
        "RetroClassics.exe",
    );
    let d = folder(
        "Old Dungeon",
        vec![exe("DOSBOX/DOSBox.exe", 3, &[("ProductName", "DOSBox")])],
        &["DOSBOX", "dungeon.conf"],
    );
    assert!(matches!(d.verdict, Verdict::Check(_)), "{d:#?}");
}

#[test]
fn folders_without_a_windows_program() {
    assert_eq!(folder("Photos", vec![], &["a.jpg"]).verdict, Verdict::NoProgram);
    let mut old = exe("old.exe", 1, &[]);
    old.program = Program::NotWindows("not a Windows program".into());
    assert_eq!(folder("Old", vec![old], &[]).verdict, Verdict::NoProgram);
}

/// A folder whose notes from GOG name this program.
fn named_by_gog(named: &str, exes: Vec<ExeFacts>, incomplete_listing: bool) -> Detection {
    let named = Some(named.to_string());
    detect(&FolderFacts { name: "Dark Cave".into(), exes, other: vec![], unfinished: None, incomplete_listing, named })
}

#[test]
fn the_program_gog_names_is_the_game() {
    let others = || vec![exe("Dark Cave.exe", 90, &[]), exe("config.exe", 1, &[])];
    for name in [
        "_windows/win64/cave.exe",
        // Without GOG's word, these would be an old-game runtime, an emulator, a side program and an installer.
        "DOSBOX/DOSBox.exe",
        "scummvm.exe",
        "mame.exe",
        "support/launcher.exe",
        "setup.exe",
    ] {
        let d = named_by_gog(name, [others(), vec![exe(name, 5, &[])]].concat(), true);
        sure(&d, name);
        assert_eq!(d.ranked[0].reasons[0].text, "GOG names it as the game", "{name}");
        assert!(d.ranked[0].score > d.ranked[1].score && d.ranked.len() == 3, "{d:#?}");
    }
}

#[test]
fn a_program_gog_names_that_cannot_run_changes_nothing() {
    let not_windows = ExeFacts { program: Program::NotWindows("text".into()), ..exe("cave.exe", 1, &[]) };
    let mut library = exe("cave.exe", 1, &[]);
    let Program::Windows(info) = &mut library.program else { panic!() };
    info.is_dll = true;
    for bad in [Some(not_windows), Some(library), None] {
        let exes: Vec<_> = [exe("north.exe", 5, &[]), exe("south.exe", 5, &[])].into_iter().chain(bad).collect();
        assert_eq!(named_by_gog("cave.exe", exes.clone(), false), folder("Dark Cave", exes, &[]));
    }
}

#[test]
fn a_game_that_is_still_copying_waits_whatever_gog_says() {
    let unfinished = Some("a.pak.filepart".into());
    let (exes, named) = (vec![exe("a.exe", 1, &[])], Some("a.exe".into()));
    let d =
        detect(&FolderFacts { name: "A".into(), exes, other: vec![], unfinished, incomplete_listing: false, named });
    assert!(matches!(d.verdict, Verdict::StillCopying(_)));
}
