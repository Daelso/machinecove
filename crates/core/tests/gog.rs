#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::gog::Bits::{B32, B64};
use machinecove_core::gog::{
    Bits, Choices, Entry, GameFile, Kind, Language, Notes, SetupComponent, SetupTask, SetupType, Taken, Wants, When,
    WindowsPart, arguments_for_steam, arrange, condition, folder, folder_name, kind, notes, part, program_run,
    safe_path, script_needs_more, size, windows_part,
};
use machinecove_core::launch::{Stand, Switch, tidied};
use proptest::prelude::*;

const MD5: &str = "5538b1f0a0c7d1b5c2f7a1a0e4b8c9d1";

fn wants(language: &str, bits: Bits) -> Wants {
    Wants { language: language.into(), bits }
}

#[test]
fn calls_are_read() {
    let p = part("before_install('5538B1f0a0c7d1b5c2f7a1a0e4b8c9d1', 'a, b/It''s.dat', 3)").unwrap();
    assert_eq!((p.md5.as_str(), p.path.as_str(), p.count, p.dependency), (MD5, "a, b/It's.dat", 3, false));
    let s = size("after_install('71907f1d82a2952005e74638e47cd0c6', 98952, 667648)").unwrap();
    assert_eq!((s.packed, s.unpacked, s.dependency), (98_952, 667_648, false));

    // The parts of Windows have calls of their own, with the same contents.
    let p = part(&format!("before_install_dependency('{MD5}', '__redist/ISI/x.exe', 1)")).unwrap();
    assert_eq!((p.path.as_str(), p.count, p.dependency), ("__redist/ISI/x.exe", 1, true));
    assert!(size(&format!("after_install_dependency('{MD5}', 1, 2)")).unwrap().dependency);

    // Spaces make no difference. The largest number is one.
    assert_eq!(part(&format!(" before_install ( '{MD5}','''' ,2 ) ")).unwrap().path, "'");
    assert_eq!(size(&format!("after_install('{MD5}',0,{})", u64::MAX)).unwrap().unpacked, u64::MAX);
}

#[test]
fn damaged_calls_are_not_read() {
    for bad in [
        "before_install('x','y',1)".to_string(),
        "after_install('x',1,1)".into(),
        "after_install(,,)".into(),
        "x(".into(),
        "(".into(),
        String::new(),
        MD5.into(),
        format!("before_install('{MD5}','y',0)"),
        format!("before_install('{MD5}','',1)"),
        format!("before_install('{MD5}','y',-1)"),
        format!("before_install('{MD5}','y',+1)"),
        format!("before_install('{MD5}','y','1')"),
        format!("before_install('{MD5}','y',99999999999999999999)"),
        format!("before_install('{MD5}','y')"),
        format!("before_install('{MD5}','y',1,1)"),
        format!("before_install('{MD5}','y',1"),
        format!("before_install('{MD5}','y',1) and more"),
        format!("before_install('{MD5}','y"),
        format!("before_install('{MD5}' 'y',1)"),
        format!("before_install('{MD5}',y,1)"),
        format!("before_uninstall('{MD5}','y',1)"),
        format!("after_install('{MD5}',1)"),
        format!("after_install('{MD5}',1,18446744073709551616)"),
        format!("after_install('{MD5}',1,)"),
        format!("after_install('é{}',1,1)", &MD5[..30]),
    ] {
        assert!(part(&bad).is_none() && size(&bad).is_none(), "{bad}");
    }
}

#[test]
fn conditions_decide_who_gets_a_file() {
    for (check, language, bits, met) in [
        (Some("check_if_install('en-US#','32#64#','')"), "en-US", B64, true),
        (Some("check_if_install('en-US#','32#64#','')"), "en-US", B32, true),
        (Some("check_if_install('en-US#','64#','')"), "en-US", B32, false),
        (Some("check_if_install('en-US#','64#','')"), "en-US", B64, true),
        (Some("check_if_install('en-US#','32#','')"), "en-US", B64, false),
        (Some("check_if_install('de-DE#fr-FR#','','')"), "en-US", B64, false),
        (Some("check_if_install('de-DE#fr-FR#','','')"), "fr-FR", B64, true),
        (Some("check_if_install('','','')"), "en-US", B64, true),
        (Some("Check_If_Install( 'EN-us#' , '64#' , '' )"), "en-US", B64, true),
        (Some("not check_if_install('de-DE#','','')"), "en-US", B64, true),
        (Some("not check_if_install('de-DE#','','')"), "de-DE", B64, false),
        (Some("not check_if_install('de-DE#','64#','')"), "de-DE", B32, true),
        (Some("not isWinXP"), "en-US", B64, true),
        (Some("Not  IsWinXP"), "en-US", B64, true),
        (Some("isWinXP"), "en-US", B64, false),
        (Some(""), "en-US", B64, true),
        (None, "en-US", B64, true),
    ] {
        assert_eq!(condition(check).unwrap().meets(&wants(language, bits)), met, "{check:?} {language} {bits:?}");
    }
}

#[test]
fn a_condition_nobody_knows_is_an_error() {
    for bad in [
        "IsAdminLoggedOn and isWinXP",
        "IsAdminLoggedOn",
        "not",
        "not not isWinXP",
        "not isWinXP and not isWinXP",
        "isWinXP or check_if_install('','','')",
        "check_if_install('en-US#','64#')",
        "check_if_install('en-US#','64#','','')",
        "check_if_install('en-US#','64#','') or True",
        "check_if_install('en-US#','128#','')",
        "check_if_install('en-US#','!32#','')",
        "check_if_install('en-US#','#','')",
        "check_if_install('en-US##de-DE#','','')",
        "check_if_install('!en-US#','','')",
        "check_if_install('*#','','')",
        "check_if_install('en-US de-DE#','','')",
        // Only an empty text was seen for the version of Windows.
        "check_if_install('en-US#','64#','10.0#')",
        "check_if_install_dependency('9dd97f16719932b0bdd6fc98a8dd9296', False)",
    ] {
        assert!(condition(Some(bad)).is_err(), "{bad}");
    }
    let long = condition(Some(&format!("\u{1b}[2J{}", "x".repeat(100_000)))).unwrap_err().to_string();
    assert!(long.len() < 300 && long.contains(r"\u{1b}"), "{long}");
}

#[test]
fn a_condition_names_what_it_depends_on() {
    let c = condition(Some("check_if_install('de-DE#fr-FR#de-DE#','64#','')")).unwrap();
    assert_eq!(c.languages().collect::<Vec<_>>(), ["de-DE", "fr-FR"]);
    for (check, only) in [
        ("check_if_install('en-US#','64#','')", Some(B64)),
        ("check_if_install('en-US#','32#','')", Some(B32)),
        ("check_if_install('en-US#','32#64#','')", None),
        ("check_if_install('en-US#','','')", None),
        ("not check_if_install('','32#','')", Some(B64)),
        ("not check_if_install('de-DE#','32#','')", None),
        ("isWinXP", None),
        ("", None),
    ] {
        assert_eq!(condition(Some(check)).unwrap().only_for(), only, "{check}");
    }
}

/// An installer with a usual choice of "full", which has the game and not the extras.
fn choices() -> Choices {
    let component = |name, types| SetupComponent { name, types, unclear: false };
    let task = |name, components, ticked| SetupTask { name, components, ticked, unclear: false };
    Choices::new(
        &[("english", 1033), ("French", 1036), ("chinese", 2052), ("klingon", 9999)],
        &[SetupType { name: "full", unclear: false }, SetupType { name: "custom", unclear: false }],
        &[
            component("game", "full,custom"),
            component("extras", "custom"),
            component("nothing", ""),
            component(r"game\music", "full"),
            SetupComponent { name: "maybe", types: "full", unclear: true },
        ],
        &[
            task("icon", "", true),
            task("shortcut", "", false),
            task("tune", "game", true),
            task("art", "extras", true),
            SetupTask { name: "either", components: "", ticked: true, unclear: true },
        ],
    )
}

fn met(when: When, language: &str, bits: Bits) -> Option<bool> {
    Some(choices().condition(&when).ok()?.meets(&wants(language, bits)))
}

#[test]
fn the_installers_own_languages_count() {
    let when = When { languages: "english french", ..When::default() };
    assert_eq!(met(when, "en-US", B64), Some(true));
    assert_eq!(met(when, "fr-FR", B64), Some(true));
    assert_eq!(met(when, "de-DE", B64), Some(false));
    assert_eq!(met(When { languages: "chinese", ..When::default() }, "zh-Hans", B64), Some(true));
    for unknown in ["klingon", "english klingon", "german", "not english", "english,french"] {
        assert_eq!(met(When { languages: unknown, ..When::default() }, "en-US", B64), None, "{unknown}");
    }
    // Together with GOG's own list, both have to agree.
    let both = When { languages: "english french", check: "check_if_install('fr-FR#de-DE#','','')", ..When::default() };
    assert_eq!(["en-US", "fr-FR", "de-DE"].map(|l| met(both, l, B64)), [Some(false), Some(true), Some(false)]);
}

#[test]
fn what_is_not_for_windows_10_is_left_out() {
    assert_eq!(met(When { other_windows: true, ..When::default() }, "en-US", B64), Some(false));
    assert_eq!(met(When::default(), "en-US", B64), Some(true));
}

#[test]
fn components_and_tasks_follow_the_usual_choice() {
    for (components, want) in [
        ("game", Some(true)),
        ("GAME", Some(true)),
        ("extras", Some(false)),
        ("extras game", Some(true)),
        ("nothing", Some(false)),
        // Such a box also depends on the one above it.
        (r"game\music", None),
        ("maybe", None),
        ("game maybe", None),
        ("unknown", None),
        ("not extras", None),
        ("game and extras", None),
    ] {
        assert_eq!(met(When { components, ..When::default() }, "en-US", B64), want, "{components}");
    }
    for (tasks, want) in [
        ("icon", Some(true)),
        ("shortcut", Some(false)),
        ("tune", Some(true)),
        ("art", Some(false)),
        ("either", None),
        ("unknown", None),
    ] {
        assert_eq!(met(When { tasks, ..When::default() }, "en-US", B64), want, "{tasks}");
    }
    let no_types = Choices::new(&[], &[], &[SetupComponent { name: "game", types: "full", unclear: false }], &[]);
    assert!(no_types.condition(&When { components: "game", ..When::default() }).is_err());
    let unclear = Choices::new(
        &[],
        &[SetupType { name: "full", unclear: true }, SetupType { name: "custom", unclear: false }],
        &[SetupComponent { name: "game", types: "full,custom", unclear: false }],
        &[],
    );
    assert!(unclear.condition(&When { components: "game", ..When::default() }).is_err());
}

#[test]
fn languages_are_known_by_number_and_code() {
    let english = Language::numbered(1033).unwrap();
    assert_eq!((english.code, english.steam), ("en-US", Some("english")));
    for (number, code, steam) in [
        (1031, "de-DE", Some("german")),
        (1034, "es-ES", Some("spanish")),
        (3082, "es-ES", Some("spanish")),
        (2058, "es-MX", Some("latam")),
        (1046, "pt-BR", Some("brazilian")),
        (2070, "pt-PT", Some("portuguese")),
        (2052, "zh-Hans", Some("schinese")),
        (1028, "zh-Hant", Some("tchinese")),
        (1042, "ko-KR", Some("koreana")),
        (1061, "et-EE", None),
    ] {
        assert_eq!(Language::numbered(number).map(|l| (l.code, l.steam)), Some((code, steam)));
        assert_eq!(Language::coded(&code.to_lowercase()).map(|l| l.code), Some(code));
    }
    assert!(Language::numbered(0).is_none() && Language::numbered(9999).is_none());
    // What the user reads, and Steam's name for what Steam itself is used in.
    let name = |code: &str| Language::coded(code).map(|l| l.name);
    assert_eq!((name("en-US"), name("en-GB")), (Some("English"), Some("English (UK)")));
    assert_eq!((name("zh-Hans"), name("af-ZA")), (Some("Chinese (simplified)"), Some("Afrikaans")));
    assert_eq!(Language::of_steam("koreana").map(|l| l.name), Some("Korean"));
    assert_eq!(Language::of_steam("english").map(|l| l.code), Some("en-US"));
    assert!(Language::of_steam("").is_none());
    assert!(Language::coded("").is_none() && Language::coded("xx-YY").is_none());
}

fn stored(destination: &str) -> Entry<'_> {
    Entry { destination: Some(destination), before: None, after: None, has_contents: true }
}

#[test]
fn files_are_sorted_into_kinds() {
    let game = |path: &str| Kind::Game(path.into());
    let windows = |path: &str| Kind::WindowsPart(path.into());
    for (destination, want) in [
        (r"{app}/localization\error_try.txt", game("localization/error_try.txt")),
        (r"{app}/dungeons\_shared\conditional.2.mash.darkest", game("dungeons/_shared/conditional.2.mash.darkest")),
        (r"{app}\goggame-1450711444.ico", game("goggame-1450711444.ico")),
        (r"{APP}\a", game("a")),
        (r"{app}\{{id}.dat", game("{id}.dat")),
        (r"{app}\webcache.zip", Kind::Own),
        (r"{app}\WebCache.zip", Kind::Own),
        (r"{app}\x/webcache.zip", game("x/webcache.zip")),
        (r"{app}\__redist\MSVC2010\vcredist_x86.exe", windows("MSVC2010/vcredist_x86.exe")),
        (r"{tmp}\gog.ico", Kind::Own),
        (r"{commonappdata}\GOG.com\supportInstaller\uninstall.dll", Kind::Own),
        (r"{commonappdata}\GOG.com\..\evil.dll", Kind::Elsewhere(r"{commonappdata}\GOG.com\..\evil.dll".into())),
        (r"{commonappdata}\Studio\x.ini", Kind::Elsewhere(r"{commonappdata}\Studio\x.ini".into())),
        (r"{userdocs}\My Games\x.ini", Kind::Elsewhere(r"{userdocs}\My Games\x.ini".into())),
        (r"{sys}\x.dll", Kind::Elsewhere(r"{sys}\x.dll".into())),
        (r"{code:Where|x}\y", Kind::Elsewhere(r"{code:Where|x}\y".into())),
        (r"{app}\{code:Where}\y", Kind::Elsewhere(r"{app}\{code:Where}\y".into())),
        (r"{application}\y", Kind::Elsewhere(r"{application}\y".into())),
        (r"{app}y", Kind::Elsewhere("{app}y".into())),
        (r"C:\y", Kind::Elsewhere(r"C:\y".into())),
        ("a\u{202e}b", Kind::Elsewhere(r"a\u{202e}b".into())),
    ] {
        assert_eq!(kind(&stored(destination)), Ok(want), "{destination}");
    }
    for bad in [r"{app}\..\x", r"{app}\", "{app}", r"{app}\\x", r"{app}\a:b", r"{app}\aux"] {
        assert!(kind(&stored(bad)).is_err(), "{bad}");
    }
}

#[test]
fn files_in_parts_are_named_by_their_calls() {
    let destination = Some(r"{tmp}/2c/5f\2c5f0bdc9111caad703c6fd7644fe524");
    let (after, after_dependency) =
        (format!("after_install('{MD5}', 1, 2)"), format!("after_install_dependency('{MD5}', 1, 2)"));
    let sorted = |before: Option<&str>, after: Option<&str>| {
        kind(&Entry { destination, before, after, has_contents: true }).ok()
    };
    let first = |path: &str| format!("before_install('{MD5}', '{path}', 2)");
    for (path, want) in [
        (r"Game_Data\level 1", Kind::Game("Game_Data/level 1".into())),
        ("__Redist/MSVC2010/x.exe", Kind::WindowsPart("MSVC2010/x.exe".into())),
        ("webcache.zip", Kind::Own),
    ] {
        assert_eq!(sorted(Some(&first(path)), Some(&after)), Some(want), "{path}");
    }
    let dependency = |path: &str| format!("before_install_dependency('{MD5}', '{path}', 1)");
    for (path, want) in [("__redist/ISI/x.exe", "ISI/x.exe"), ("x.exe", "x.exe")] {
        let before = dependency(path);
        assert_eq!(sorted(Some(&before), Some(&after_dependency)), Some(Kind::WindowsPart(want.into())));
    }
    assert_eq!(sorted(None, Some(&after)), Some(Kind::NextPart));
    assert_eq!(sorted(None, Some(&after_dependency)), Some(Kind::NextPart));
    // The library may give a missing text as an empty one.
    assert_eq!(sorted(Some(""), Some("")), Some(Kind::Own));

    // A call that is not understood may hide a file of the game, wherever the installer puts it.
    assert_eq!(sorted(Some("before_something()"), Some(&after)), None);
    assert_eq!(sorted(None, Some("after_something()")), None);
    assert_eq!(sorted(Some(&first("x")), None), None);
    assert_eq!(sorted(Some(&first("x")), Some(&after_dependency)), None);
    assert_eq!(sorted(Some(&dependency("x")), Some(&after)), None);
    assert_eq!(sorted(Some(&first("../x")), Some(&after)), None);
    let empty = Entry { destination, before: Some(&first("x")), after: Some(&after), has_contents: false };
    assert!(kind(&empty).is_err());
}

#[test]
fn entries_without_contents_or_destination() {
    let nothing = Entry { destination: None, before: None, after: None, has_contents: false };
    assert_eq!(kind(&nothing), Ok(Kind::Own), "the uninstaller, which every installer lists first");
    assert!(matches!(kind(&Entry { has_contents: true, ..nothing }), Ok(Kind::Elsewhere(_))));
    // A file that should lie beside the installer.
    let outside = Entry { has_contents: false, ..stored(r"{app}\data.pak") };
    assert_eq!(kind(&outside), Ok(Kind::Elsewhere(r"{app}\data.pak".into())));
}

#[test]
fn only_folders_of_the_game_are_made() {
    for (destination, want) in [
        (r"{app}/dungeons\cove\maps", Some("dungeons/cove/maps")),
        (r"{app}\saves\", Some("saves")),
        ("{app}", None),
        (r"{app}\", None),
        (r"{app}\__redist", None),
        (r"{app}\__redist\ISI", None),
        (r"{app}\{code:Where}", None),
        (r"{commonappdata}\GOG.com", None),
        ("", None),
    ] {
        assert_eq!(folder(destination), Ok(want.map(String::from)), "{destination}");
    }
    assert!(folder(r"{app}\..\x").is_err());
}

#[test]
fn unsafe_paths_are_refused() {
    assert_eq!(safe_path(r"dungeons\cove/maps").unwrap(), "dungeons/cove/maps");
    let longest = [&"a".repeat(250); 7].map(String::as_str).join("/") + "/" + &"b".repeat(243);
    assert_eq!(longest.len(), 2000);
    for good in
        ["a", ".hidden", "a..b", " a", "It's (1) [2] {3} é.dat", "console.txt", "com10", &"é".repeat(127), &longest]
    {
        assert_eq!(safe_path(good).as_deref(), Ok(good));
    }
    for bad in [
        "",
        "/a",
        r"\a",
        "a/",
        "a//b",
        r"a\/b",
        ".",
        "..",
        "a/../b",
        "a/./b",
        "C:/a",
        "C:",
        "a:b",
        "a\0b",
        "a\nb",
        "a\u{7f}b",
        "a<b",
        "a>b",
        "a\"b",
        "a|b",
        "a?b",
        "a*b",
        "CON",
        "con",
        "a/NUL.txt",
        "aux.tar.gz",
        "prn .txt",
        "com1",
        "LPT9.x",
        "com¹",
        "CONIN$",
        "conout$",
        "a.",
        "a ",
        "a. ",
        "a./b",
        "a /b",
        "...",
        &"a".repeat(256),
        &"é".repeat(128),
        &(longest.clone() + "b"),
    ] {
        assert!(safe_path(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_title_becomes_a_folder_name() {
    for (title, want) in [
        ("Darkest Dungeon®", "Darkest Dungeon"),
        ("Citizen Sleeper", "Citizen Sleeper"),
        ("A/B: C?", "A B C"),
        ("The Fire's Edge", "The Fire's Edge"),
        ("CON", "CON game"),
        ("nul.x", "nul game.x"),
        ("$x", "x"),
        ("say \"hi\" `now`", "say hi now"),
        ("S.T.A.L.K.E.R.", "S.T.A.L.K.E.R"),
        ("What now... ", "What now"),
        (".hack//G.U.", "hack G.U"),
        ("a\u{202e}b\tc", "a b c"),
        ("東方紅魔郷", "東方紅魔郷"),
        ("???", "GOG game"),
        ("®", "GOG game"),
        ("", "GOG game"),
    ] {
        assert_eq!(folder_name(title), want, "{title:?}");
    }
    // Room for " (GOG 2)" in the 255 bytes a drive allows.
    assert_eq!(folder_name(&"a".repeat(300)).len(), 200);
    assert_eq!(folder_name(&format!("{} {}", "é".repeat(99), "é".repeat(200))).len(), 198);
}

fn file(path: &str, size: u64, checksum: &str) -> GameFile {
    GameFile { path: path.into(), size, checksum: checksum.into() }
}

#[test]
fn names_that_differ_only_in_case_become_one() {
    let files = vec![
        file("Data/a.txt", 1, "x"),
        file("data/Sub/b.txt", 1, "y"),
        file("DATA/sub/c", 1, "z"),
        file("data", 1, ""),
    ];
    let layout = arrange(files[..3].to_vec(), &["dAtA/SUB".into(), "data/New/Deep".into(), "DATA/new".into()]).unwrap();
    assert_eq!(layout.files, ["Data/a.txt", "Data/Sub/b.txt", "Data/Sub/c"].map(|p| Some(p.to_string())));
    assert_eq!(layout.folders, ["Data/New/Deep"], "the others are there already");
    // A file and a folder cannot share a name, whichever comes first.
    assert!(arrange(files.clone(), &[]).unwrap_err().to_string().contains("\"data\""));
    assert!(arrange(files.into_iter().rev().collect(), &[]).is_err());
    assert!(arrange(vec![file("a", 1, "x")], &["A".into()]).is_err());
    assert!(arrange(vec![file("ß", 1, "x"), file("ss", 1, "y"), file("Ä", 1, "x"), file("ü", 1, "y")], &[]).is_ok());
    assert!(arrange(vec![file("ä", 1, "x"), file("Ä", 1, "y")], &[]).is_err());
}

#[test]
fn the_same_file_twice_is_one_file() {
    let layout = arrange(vec![file("a/x", 5, "sum"), file("A/X", 5, "sum")], &[]).unwrap();
    assert_eq!(layout.files, [Some("a/x".to_string()), None]);
    // Empty files are equal, even if their checksums are of different kinds.
    assert!(arrange(vec![file("x", 0, "md5"), file("x", 0, "sha1")], &[]).is_ok());
    for other in [file("a/X", 5, "other"), file("a/x", 6, "sum")] {
        let error = arrange(vec![file("a/x", 5, "sum"), other], &[]).unwrap_err().to_string();
        assert!(error.to_lowercase().contains("a/x"), "{error}");
    }
}

/// What one installer brings, compared with another one's.
#[test]
fn the_first_thing_that_would_replace_another_is_named() {
    let game = [file("Data/a.txt", 1, "x"), file("play.exe", 5, "p"), file("empty", 0, "md5")];
    let taken = Taken::by(game.to_vec(), &["Maps/Deep".into()]).unwrap();
    let clash = |files: &[GameFile], folders: &[&str]| {
        taken.clash(files, &folders.iter().map(|folder| folder.to_string()).collect::<Vec<_>>())
    };
    // The same file, new ones, and the same folders in other capitals.
    let fine =
        [file("DATA/A.TXT", 1, "x"), file("data/b", 1, "y"), file("maps/deep/c", 1, "z"), file("EMPTY", 0, "sha1")];
    assert_eq!(clash(&fine, &["data", "maps/deep/new"]), None);
    for other in [file("data/A.txt", 1, "y"), file("DATA/a.txt", 2, "x")] {
        assert_eq!(clash(&[fine[1].clone(), other.clone()], &[]), Some(other.path));
    }
    // A file and a folder cannot share a name, whichever it is.
    assert_eq!(clash(&[file("maps", 1, "x")], &[]).unwrap(), "maps");
    assert_eq!(clash(&[file("play.exe/x", 1, "x")], &[]).unwrap(), "play.exe/x");
    assert_eq!(clash(&[], &["Play.exe/more"]).unwrap(), "Play.exe/more");
}

proptest! {
    /// The page and the install have to agree about what fits together.
    #[test]
    fn what_clashes_cannot_be_arranged(
        a in proptest::collection::vec(("[abAB](/[abAB]){0,2}", 0..2_u64, "[xy]"), 0..5),
        b in proptest::collection::vec(("[abAB](/[abAB]){0,2}", 0..2_u64, "[xy]"), 0..5),
        folders in proptest::collection::vec("[abAB](/[abAB]){0,2}", 0..3),
    ) {
        let files = |all: Vec<(String, u64, String)>| -> Vec<GameFile> {
            all.iter().map(|(path, size, checksum)| file(path, *size, checksum)).collect()
        };
        let (a, b) = (files(a), files(b));
        prop_assume!(arrange(a.clone(), &[]).is_ok() && arrange(b.clone(), &folders).is_ok());
        let clash = Taken::by(a.clone(), &[]).unwrap().clash(&b, &folders);
        prop_assert_eq!(clash.is_some(), arrange([a, b].concat(), &folders).is_err());
    }
}

#[test]
fn the_number_of_folders_has_a_limit() {
    let deep = |n: usize| format!("{n}{}", "/a".repeat(900));
    assert!(arrange(vec![], &(0..100).map(deep).collect::<Vec<_>>()).is_ok());
    assert!(arrange(vec![], &(0..200).map(deep).collect::<Vec<_>>()).is_err());
}

/// Notes with this list of tasks, and more fields that nobody reads.
fn game_with(tasks: &str) -> Option<Notes> {
    notes(
        format!(
            r#"{{ "languages": ["en-US"], "version": 1, "name": "Pretend Game", "language": "English", "gameId": "1000000001",
            "rootGameId": "1000000001", "buildId": "55555", "playTasks": {tasks} }}"#
        )
        .as_bytes(),
    )
}

/// The program, start folder and arguments of the only task, which is the primary one.
fn main_of(fields: &str) -> Option<(String, Option<String>, String)> {
    let game = game_with(&format!(r#"[{{ "isPrimary": true, "category": "game", {fields} }}]"#)).unwrap();
    game.main.map(|task| (task.path, task.start, task.arguments))
}

#[test]
fn the_notes_of_a_game_are_read() {
    let tasks = r#"[ { "isPrimary": false, "type": "FileTask", "path": "config.exe" }, { "type": "URLTask", "link": "http://x" },
        { "category": "game", "isPrimary": true, "languages": ["en-US"], "name": "x", "path": "bin/play.exe", "type": "FileTask", "url": "" } ]"#;
    let game = game_with(tasks).unwrap();
    assert_eq!(
        (game.name.as_str(), game.game_id.as_str(), game.root_id.as_str()),
        ("Pretend Game", "1000000001", "1000000001")
    );
    assert_eq!(game.build.as_deref(), Some("55555"));
    let main = game.main.clone().unwrap();
    assert_eq!((main.path.as_str(), main.start, main.arguments.as_str()), ("bin/play.exe", None, ""));
    assert!(!game.is_addon());
}

#[test]
fn the_notes_of_a_dlc_are_read() {
    let text = r#"{ "name": "Pretend Game\u00ae: More   ", "gameId": "1000000002", "rootGameId": "1000000001", "playTasks": [] }"#;
    let dlc = notes(text.as_bytes()).unwrap();
    assert_eq!((dlc.name.as_str(), dlc.build.clone(), dlc.main.clone()), ("Pretend Game: More", None, None));
    assert!(dlc.is_addon());
    // Some programs put a mark in front of such a file.
    assert_eq!(notes(format!("\u{feff}{text}").as_bytes()), Some(dlc));
}

#[test]
fn a_task_has_a_start_folder_and_arguments() {
    let dosbox = r#""type": "FileTask", "path": "DOSBOX\\DOSBox.exe", "workingDir": "DOSBOX", "arguments": " -conf \"..\\a.conf\" ""#;
    assert_eq!(
        main_of(dosbox),
        Some(("DOSBOX/DOSBox.exe".into(), Some("DOSBOX".into()), r#"-conf "..\a.conf""#.into()))
    );
    for (start, want) in [
        (r"a\\b/", Some("a/b")),
        // The game's folder itself.
        (".", Some("")),
        ("", None),
        ("..", None),
        ("/", None),
        (r"C:\\x", None),
    ] {
        let fields = format!(r#""type": "FileTask", "path": "a.EXE", "workingDir": "{start}""#);
        assert_eq!(main_of(&fields), Some(("a.EXE".into(), want.map(String::from), String::new())), "{start}");
    }
}

#[test]
fn a_task_that_is_no_program_of_the_game_does_not_count() {
    for fields in [
        r#""type": "URLTask", "link": "http://x""#,
        r#""type": "URLTask", "path": "play.exe""#,
        r#""type": "FileTask""#,
        r#""type": "FileTask", "path": null"#,
        r#""type": "FileTask", "path": "manual.pdf""#,
        r#""type": "FileTask", "path": "../play.exe""#,
        r#""type": "FileTask", "path": "C:\\play.exe""#,
        r#""type": "FileTask", "path": "/play.exe""#,
        r#""path": "play.exe""#,
    ] {
        assert_eq!(main_of(fields), None, "{fields}");
    }
    assert_eq!(game_with(r#"[{ "type": "FileTask", "path": "play.exe" }]"#).unwrap().main, None);
    assert_eq!(game_with("[]").unwrap().main, None);
}

#[test]
fn damaged_notes_are_no_notes() {
    let good = r#"{"name":"x","gameId":"1","rootGameId":"1","buildId":"2","playTasks":[]}"#;
    assert!(notes(good.as_bytes()).is_some());
    for cut in 0..good.len() {
        assert_eq!(notes(&good.as_bytes()[..cut]), None, "cut at {cut}");
    }
    for (from, to) in [
        (r#""gameId":"1""#, r#""gameId":1"#),
        (r#""gameId":"1""#, r#""gameId":"../1""#),
        (r#""gameId":"1""#, r#""gameId":"""#),
        (r#""rootGameId":"1","#, ""),
        (r#""rootGameId":"1""#, r#""rootGameId":"x""#),
        (r#""name":"x""#, r#""name":5"#),
        ("[]", r#"[{"path":5}]"#),
        ("[]", "{}"),
        ("x", "\0"),
    ] {
        assert_eq!(notes(good.replacen(from, to, 1).as_bytes()), None, "{to}");
    }
    let nested = "[".repeat(1_000_000);
    assert_eq!(notes(nested.as_bytes()), None);
    assert_eq!(notes(good.replace("[]", &nested).as_bytes()), None);
    assert_eq!(notes(b"\xff\xfe{\0}\0"), None);
    assert_eq!(notes(&[good.as_bytes(), &vec![b' '; 2 << 20]].concat()), None, "too large");
    // A name that is missing or strange does not make the rest wrong.
    let name = |text: &str| notes(good.replace(r#""name":"x","#, text).as_bytes()).unwrap().name;
    assert_eq!(name(""), "");
    assert_eq!(name(r#""name":" \u202eA™  \u001b[1m B© ","#), "A [1m B");
    assert_eq!(name(&format!(r#""name":"{}","#, "é".repeat(9999))).chars().count(), 200);
}

#[test]
fn a_script_needs_more_unless_it_only_names_the_saves() {
    let script = |actions: &str| script_needs_more(format!(r#"{{"productId":"1","actions":[{actions}]}}"#).as_bytes());
    let action =
        |name: &str| format!(r#"{{"name":"x","languages":["*"],"install":{{"action":"{name}","arguments":{{}}}}}}"#);
    assert!(!script(""));
    assert!(!script(&action("savePath")));
    assert!(!script(&[action("savePath"), action("savePath")].join(",")));
    for name in ["setRegistry", "delRegistry", "Execute", "supportData", "installSDB", "somethingNew", ""] {
        assert!(script(&[action("savePath"), action(name)].join(",")), "{name}");
    }
    assert!(script(r#"{"name":"x"}"#));
    for damaged in ["", "{}", "[]", r#"{"actions":[}"#, r#"{"actions":{}}"#, &"[".repeat(1_000_000)] {
        assert!(script_needs_more(damaged.as_bytes()));
    }
}

#[test]
fn proton_brings_some_parts_of_windows() {
    let missing = |name: &str| WindowsPart::Missing(name.into());
    for (path, want) in [
        ("MSVC2026/VC_redist.x86.exe", WindowsPart::Proton("Visual C++")),
        ("MSVC2026_x64/VC_redist.x64.exe", WindowsPart::Proton("Visual C++")),
        (r"msvc2010\vcredist_x86.exe", WindowsPart::Proton("Visual C++")),
        ("DirectX/DXSETUP.exe", WindowsPart::Proton("DirectX")),
        ("ISI/scriptinterpreter.exe", WindowsPart::Own),
        ("dotNet4/dotNetFx40_Full_x86_x64.exe", missing(".NET")),
        ("PhysX/PhysX.msi", missing("PhysX")),
        ("OpenAL/oalinst.exe", missing("OpenAL")),
        ("XNA4/xnafx40_redist.msi", missing("XNA")),
        ("MSVCevil/x.exe", missing("MSVCevil")),
        ("DirectX2/x.exe", missing("DirectX2")),
        ("New\u{202e}Thing/x.exe", missing(r"New\u{202e}Thing")),
        ("x.exe", missing("x.exe")),
        ("", missing("")),
    ] {
        assert_eq!(windows_part(path), want, "{path}");
    }
}

#[test]
fn a_program_the_installer_would_run_is_judged_by_its_place() {
    for (program, want) in [
        ("{app}/__redist/MSVC2026/VC_redist.x86.exe", WindowsPart::Proton("Visual C++")),
        (r"{app}\__redist\ISI\scriptinterpreter.exe", WindowsPart::Own),
        (r"{app}\__redist\PhysX\PhysX.msi", WindowsPart::Missing("PhysX".into())),
        (r"{app}\__redist\MSVC2026\..\..\x.exe", WindowsPart::Missing("x.exe".into())),
        (r"{app}\MSVC2026\x.exe", WindowsPart::Missing("x.exe".into())),
        (r"{tmp}\DirectX\DXSETUP.exe", WindowsPart::Missing("DXSETUP.exe".into())),
        ("setup.exe", WindowsPart::Missing("setup.exe".into())),
    ] {
        assert_eq!(program_run(program), want, "{program}");
    }
}

#[test]
fn arguments_are_quoted_for_a_shell() {
    for (windows, want) in [
        ("", ""),
        ("  ", ""),
        ("-dx11 -w=1920", "-dx11 -w=1920"),
        (r#"-conf "..\dosbox x.conf" -c exit"#, r"-conf '..\dosbox x.conf' -c exit"),
        (r"a\b\\c", r"'a\b\\c'"),
        (r#"\"a\\" b\\\"c"#, r#"'"a\ b\"c'"#),
        (r#""" x"#, "'' x"),
        (r#"pre"fix and"post"#, "'prefix andpost'"),
        ("it's $HOME `x` ;rm *", r"'it'\''s' '$HOME' '`x`' ';rm' '*'"),
        ("\"not closed", "'not closed'"),
        ("a\tb", "a b"),
    ] {
        assert_eq!(arguments_for_steam(windows).as_deref(), Some(want), "{windows}");
    }
    let refused = [
        "a\nb",
        "a\u{1b}b",
        "a\u{202e}b",
        "\"a\tb\"",
        // The space of another alphabet, which Steam's line does not keep.
        "a\u{a0}b",
        // Steam puts the game in its place, whatever quotes are around it.
        "%command%",
        "x%command%y",
        // Programs do not agree on what two quotes mean here.
        r#""a""b""#,
        r#"""""#,
    ];
    for text in refused {
        assert_eq!(arguments_for_steam(text), None, "{text:?}");
    }
    assert_eq!(arguments_for_steam(&"x".repeat(2001)), None, "Steam's line would be cut");
    let line = arguments_for_steam(r#"-conf "it's x.conf""#).unwrap();
    assert_eq!(Switch::Window.stand(&line), Some(Stand::Off), "the menu's switches understand it");
}

/// One argument as programs write it for Windows.
fn for_windows(word: &str) -> String {
    let (mut text, mut backslashes) = ("\"".to_string(), 0);
    for c in word.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                text.push_str(&"\\".repeat(backslashes + 1));
                backslashes = 0;
            }
            _ => backslashes = 0,
        }
        text.push(c);
    }
    text + &"\\".repeat(backslashes) + "\""
}

proptest! {
    #[test]
    fn an_accepted_path_stays_below_its_folder(raw in r#"([a-c.:/\\ ]|\.\.|CON|é|\PC|.){0,12}"#) {
        if let Ok(path) = safe_path(&raw) {
            let whole = std::path::Path::new("/r").join(&path);
            let below: Vec<_> = whole.strip_prefix("/r").unwrap().components().collect();
            prop_assert!(below.iter().all(|c| matches!(c, std::path::Component::Normal(_))), "{}", path);
            prop_assert_eq!(below.len(), raw.split(['/', '\\']).count());
        }
    }

    #[test]
    fn a_folder_name_is_always_a_safe_name(title in r#"([a-c.:/\\ $"'`®]|CON|nul|é|.){0,300}"#) {
        let name = folder_name(&title);
        prop_assert_eq!(safe_path(&name), Ok(name.clone()));
        prop_assert!(!name.contains(['/', '$', '`', '"']) && !name.starts_with('.'), "{}", name);
        prop_assert!(name.len() <= 205, "{}", name);
    }

    #[test]
    fn no_text_makes_the_readers_panic(
        text in r"(not |isWinXP|check_if_install|before_install|after_install|\(|\)|'|,|#|en-US|64|\{app\}|\\|/| |.){0,20}"
    ) {
        let _ = (part(&text), size(&text), condition(Some(&text)), folder(&text), kind(&stored(&text)));
        let _ = kind(&Entry { destination: None, before: Some(&text), after: Some(&text), has_contents: true });
        let _ = choices().condition(&When { languages: &text, components: &text, tasks: &text, ..When::default() });
    }

    #[test]
    fn a_name_in_a_call_comes_back_as_it_was(path in r"([a-z',() \\/]|.){1,30}") {
        let call = format!("before_install('{MD5}', '{}', 7)", path.replace('\'', "''"));
        prop_assert_eq!(part(&call).map(|p| p.path), Some(path));
    }

    #[test]
    fn a_shell_gives_back_the_same_words(words in prop::collection::vec(r#"([a-z]|[\\"' $`*?~#;&|<>(){}!=%-]|é|\PC){0,8}"#, 1..5)) {
        let windows: Vec<String> = words.iter().map(|word| for_windows(word)).collect();
        // Characters that nobody can see are refused, and tested above.
        let Some(line) = arguments_for_steam(&windows.join(" ")) else {
            prop_assert!(words.iter().any(|word| tidied(&format!("x{word}x")) != format!("x{word}x")), "{:?}", words);
            return Ok(());
        };
        let shell = std::process::Command::new("sh").arg("-c").arg(format!(r"printf '%s\n' {line}")).output().unwrap();
        prop_assert_eq!(String::from_utf8(shell.stdout).unwrap(), words.join("\n") + "\n", "{}", line);
    }

    #[test]
    fn no_bytes_make_the_notes_panic(bytes in prop::collection::vec(any::<u8>(), 0..200), text in ".{0,100}") {
        let _ = (notes(&bytes), script_needs_more(&bytes), notes(text.as_bytes()));
        let _ = (windows_part(&text), program_run(&text), arguments_for_steam(&text));
    }
}
