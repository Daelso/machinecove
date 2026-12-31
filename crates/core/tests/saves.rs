use machinecove_core::saves::{Fit, Kind, Listed, Place, Root, fitting, is_safe_path, place_from_list};
use proptest::prelude::*;
use std::path::{Component, Path};
use std::time::{Duration, Instant};

fn place(kind: Kind, path: &str) -> Place {
    Place { root: Root::Proton, path: path.into(), kind }
}

#[test]
fn a_folder_covers_all_below_it_whatever_the_case() {
    let p = place(Kind::Folder, "users/steamuser/Documents/Ox");
    assert!(p.covers("users/steamuser/documents/OX/a/b.sav"));
    assert!(!p.covers("users/steamuser/Documents/Oxen/b.sav"));
    assert!(!p.covers("users/steamuser/Documents/Ox"), "the folder is not a file in it");
    assert!(place(Kind::Folder, "").covers("anything/at/all"), "the complete folder of a game");
}

#[test]
fn a_chosen_folder_is_never_a_pattern() {
    assert!(place(Kind::Folder, "a/[1]").covers("a/[1]/x"));
    assert!(!place(Kind::Folder, "a/[1]").covers("a/1/x"));
    assert!(!place(Kind::Folder, "*").covers("a/x"));
    assert!(!place(Kind::Loose, "*").covers("a/x"));
}

#[test]
fn loose_covers_only_files_directly_inside() {
    let p = place(Kind::Loose, "users/steamuser/Documents");
    assert!(p.covers("users/steamuser/Documents/a.sav"));
    assert!(!p.covers("users/steamuser/Documents/x/a.sav"));
    assert!(!p.covers("users/steamuser/a.sav"));
}

#[test]
fn patterns_work_like_those_of_the_list() {
    for (pattern, file, covered) in [
        ("Saves/*.dat", "saves/USER1.DAT", true),
        ("Saves/*.dat", "Saves/x/user1.dat", false),
        ("Saves/slot?", "Saves/slot1/deep/a", true),
        ("Saves/slot?", "Saves/slot", false),
        ("Saves", "Saves/deep/a", true),
        ("Saves/one.sav", "Saves/one.sav", true),
        ("**/*.sav", "a/b/c.sav", true),
        ("**/*.sav", "c.sav", true),
        ("a/**/b/x", "a/b/x", true),
        ("a/**/b/x", "a/1/2/b/x", true),
        ("a/**/b/x", "a/1/2/x", false),
        ("Saves/[ab]*", "Saves/beta", true),
        ("Saves/[!ab]*", "Saves/beta", false),
        ("Saves/[!ab]*", "Saves/gamma", true),
        ("Saves/[0-9]", "Saves/7", true),
        ("Saves/[A-C]x", "Saves/bX", true),
        ("Saves/[", "Saves/[", true),
        ("Saves/ÄÖ*", "saves/äöx", true),
    ] {
        assert_eq!(place(Kind::Pattern, pattern).covers(file), covered, "{pattern} and {file}");
    }
}

#[test]
fn a_hostile_pattern_takes_no_time() {
    let start = Instant::now();
    let stars = format!("{}b", "*a".repeat(60));
    assert!(!place(Kind::Pattern, &stars).covers(&"a".repeat(250)));
    let deep = format!("{}b", "**/a/".repeat(60));
    assert!(!place(Kind::Pattern, &deep).covers(&vec!["a"; 250].join("/")));
    assert!(start.elapsed() < Duration::from_secs(1), "{:?}", start.elapsed());
}

#[test]
fn only_folders_that_could_hold_something_are_looked_into() {
    for (kind, path, folder, worth) in [
        (Kind::Folder, "a/b", "A", true),
        (Kind::Folder, "a/b", "a/b", true),
        (Kind::Folder, "a/b", "a/b/c", true),
        (Kind::Folder, "a/b", "a/c", false),
        (Kind::Loose, "a/b", "a", true),
        (Kind::Loose, "a/b", "a/b", true),
        (Kind::Loose, "a/b", "a/b/c", false),
        (Kind::Pattern, "*.dat", "a", false),
        (Kind::Pattern, "a/*/x.dat", "a", true),
        (Kind::Pattern, "a/*/x.dat", "a/b", true),
        (Kind::Pattern, "a/*/x.dat", "a/b/c", false),
        (Kind::Pattern, "a/b*", "a/bc/d", true),
        (Kind::Pattern, "a/**/x.dat", "a/b/c/d", true),
        (Kind::Pattern, "a/**/x.dat", "b", false),
    ] {
        assert_eq!(place(kind, path).may_hold(folder), worth, "{path} and {folder}");
    }
}

#[test]
fn a_place_has_its_own_folders() {
    assert!(place(Kind::Folder, "a/b").has_folder("a/B") && place(Kind::Folder, "a/b").has_folder("a/b/c"));
    assert!(!place(Kind::Folder, "a/b").has_folder("a"));
    assert!(place(Kind::Pattern, "a/b*").has_folder("a/bc") && !place(Kind::Pattern, "a/b/*.sav").has_folder("a/b"));
    assert!(!place(Kind::Loose, "a").has_folder("a") && !place(Kind::Loose, "a").has_folder("a/b"));
}

#[test]
fn unsafe_paths_are_recognised() {
    for bad in ["", "/a", "a//b", "a/", "../a", "a/..", "a/./b", ".", "a\\b", "a\0b"] {
        assert!(!is_safe_path(bad), "{bad:?}");
    }
    for good in ["a", "a/b.sav", "..a/b..", "ä ö/[x]", "a:b"] {
        assert!(is_safe_path(good), "{good:?}");
    }
}

#[test]
fn places_of_the_list_become_places_here() {
    let user = "users/steamuser";
    for (raw, root, path) in [
        ("<base>/Saves/*.celeste", Root::Game, "Saves/*.celeste".to_string()),
        ("<base>/save.dat", Root::Game, "save.dat".into()),
        ("<home>/AppData/LocalLow/Acid Wizard Studio/DARKWOOD", Root::Proton, {
            format!("{user}/AppData/LocalLow/Acid Wizard Studio/DARKWOOD")
        }),
        ("<home>/Saved Games/Ox", Root::Proton, format!("{user}/Saved Games/Ox")),
        ("<winAppData>/StardewValley/Saves", Root::Proton, format!("{user}/AppData/Roaming/StardewValley/Saves")),
        ("<winLocalAppData>/Ox", Root::Proton, format!("{user}/AppData/Local/Ox")),
        ("<winLocalAppDataLow>/Ox", Root::Proton, format!("{user}/AppData/LocalLow/Ox")),
        ("<winDocuments>/My Games/Ox/<storeUserId>", Root::Proton, format!("{user}/Documents/My Games/Ox/*")),
        ("<winDocuments>/Ox/<osUserName>.sav", Root::Proton, format!("{user}/Documents/Ox/*.sav")),
        ("<winPublic>/Documents/Ox", Root::Proton, "users/Public/Documents/Ox".into()),
        ("<winProgramData>/Ox", Root::Proton, "ProgramData/Ox".into()),
        ("<winDocuments>\\Ox\\saves/", Root::Proton, format!("{user}/Documents/Ox/saves")),
    ] {
        assert_eq!(place_from_list(raw), Some(Place { root, path, kind: Kind::Pattern }), "{raw}");
    }
}

#[test]
fn places_that_are_too_wide_or_elsewhere_are_ignored() {
    for raw in [
        "",
        "<base>",
        "<base>/",
        "<base>/*",
        "<base>/**/x.sav",
        "<base>/[a-z]*",
        "<base>/../x",
        "<base>/./x",
        "<winAppData>/<storeUserId>",
        "<winAppData>/*/save",
        "<winDocuments>",
        "<winDocuments>/My Games",
        "<winDocuments>/my games/*",
        "<home>",
        "<home>/AppData",
        "<home>/AppData/Local",
        "<home>/AppData/*/Ox",
        "<home>/Saved Games",
        "<winPublic>/Documents",
        "<home>/App*",
        "<home>/[A]ppData",
        "<home>/[a]ppdata/Loc*",
        "<home>/Doc*/My Games",
        "<winDocuments>/My*",
        "<winPublic>/Doc*",
        "<home>/Sav*/*",
        "<home>/Sav*/Ox",
        "<home>/App*/Roaming/*",
        "<home>/App*/*/*",
        "<home>/AppData/Loc??/Ox",
        "<winDocuments>/M*/*",
        "<winPublic>/Doc*/*",
        "<winPublic>/**/Ox",
        "<winLocalAppData>Low/x",
        "x<winAppData>/y",
        "<root>/userdata/1",
        "<winDir>/x",
        "<xdgData>/x",
        "<new>/x",
        "<base>/<new>/x",
        "C:/x",
        "/x",
        "x",
    ] {
        assert_eq!(place_from_list(raw), None, "{raw}");
    }
}

fn listed(title: &str, steam: Option<u32>) -> Listed {
    Listed { title: title.into(), steam, places: vec![], registry: false }
}

#[test]
fn a_game_fits_by_its_store_number_or_its_exact_title() {
    let list =
        [listed("Darkwood", Some(5)), listed("Dark-Wood!", Some(6)), listed("Ox", Some(7)), listed("Ox 2", None)];
    let title = |fit: Fit| match fit {
        Fit::One(l) => l.title.clone(),
        Fit::Several => "several".into(),
        Fit::None => "none".into(),
    };
    assert_eq!(title(fitting(&list, "ox", None)), "Ox");
    assert_eq!(title(fitting(&list, "OX: 2", None)), "Ox 2");
    assert_eq!(title(fitting(&list, "Ox 3", None)), "none");
    assert_eq!(title(fitting(&list, "Darkwood", None)), "several");
    assert_eq!(title(fitting(&list, "Darkwood", Some(6))), "Dark-Wood!", "the user chose this store game");
    assert_eq!(title(fitting(&list, "Ox", Some(99))), "Ox", "a store game the list does not know");
    let odd = [listed("???", None)];
    assert_eq!(title(fitting(&odd, "!!!", None)), "none");
}

proptest! {
    #[test]
    fn no_safe_path_leaves_its_folder(text in ".{0,40}|[a./\\\\*]{0,12}") {
        if is_safe_path(&text) {
            let joined = Path::new("/r").join(&text);
            let mut parts = joined.components();
            prop_assert_eq!(parts.next(), Some(Component::RootDir));
            prop_assert_eq!(parts.next(), Some(Component::Normal("r".as_ref())));
            prop_assert!(parts.clone().count() > 0);
            prop_assert!(parts.all(|c| matches!(c, Component::Normal(_))));
        }
    }

    #[test]
    fn nothing_in_the_list_leaves_its_folder(
        start in "(<base>|<home>|<winAppData>|<winDocuments>|<root>)?",
        rest in "[a./\\\\*?<>\\[\\]-]{0,16}",
    ) {
        if let Some(p) = place_from_list(&format!("{start}{rest}")) {
            prop_assert!(is_safe_path(&p.path), "{:?}", p);
            for file in ["users/steamuser/Documents/a", "a/a", "users/steamuser/a/a/a"] {
                // A file that belongs here is always reached.
                let mut folders = file.match_indices('/').filter_map(|(i, _)| file.get(..i));
                prop_assert!(!p.covers(file) || folders.all(|f| p.may_hold(f)), "{:?} and {}", p, file);
            }
        }
    }
}
