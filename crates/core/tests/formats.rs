#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::{
    appid, appinfo, bvdf, compat, pe,
    shortcuts::{Field, NewShortcut, Shortcuts},
    tvdf,
};
use machinecove_testkit::{self as kit, FakeExe};
use proptest::prelude::*;
use std::io::{BufReader, Cursor};

fn new(app_id: u32, name: &str) -> NewShortcut {
    NewShortcut {
        app_id,
        name: name.into(),
        exe: format!("\"/games/{name}/a.exe\""),
        start_dir: format!("\"/games/{name}\""),
        icon: String::new(),
        launch_options: String::new(),
    }
}

// ---- app IDs

#[test]
fn app_id_is_crc_of_quoted_exe_and_name_with_the_top_bit() {
    // crc32("123456789") is the published check value 0xCBF43926.
    assert_eq!(appid::calculate("12345", "6789"), 0xCBF4_3926);
    assert!(appid::calculate("\"/a.exe\"", "A") >= 0x8000_0000);
}

#[test]
fn app_id_avoids_ids_already_in_use() {
    let first = appid::allocate("\"/a.exe\"", "A", |_| false);
    let second = appid::allocate("\"/a.exe\"", "A", |id| id == first);
    assert_eq!(first, appid::calculate("\"/a.exe\"", "A"));
    assert_ne!(first, second);
    assert!(second >= 0x8000_0000);
}

// ---- shortcuts.vdf

#[test]
fn untouched_shortcuts_come_back_byte_for_byte() {
    let file = kit::shortcuts_file(&kit::awkward_shortcuts());
    assert_eq!(Shortcuts::parse(&file).unwrap().to_bytes(), file);
}

#[test]
fn a_missing_final_end_marker_is_kept_as_it_was() {
    let mut file = kit::shortcuts_file(&kit::awkward_shortcuts());
    file.pop();
    assert_eq!(Shortcuts::parse(&file).unwrap().to_bytes(), file);
}

#[test]
fn adding_leaves_the_other_entries_bytes_alone() {
    let file = kit::shortcuts_file(&kit::awkward_shortcuts());
    let mut s = Shortcuts::parse(&file).unwrap();
    s.add(&new(0x9000_0000, "Ōkami"));
    let out = s.to_bytes();
    assert_eq!(out[..file.len() - 2], file[..file.len() - 2]);
    let back = Shortcuts::parse(&out).unwrap();
    let added = back.find(0x9000_0000).unwrap();
    assert_eq!(added.name, "Ōkami");
    assert_eq!(added.exe, "\"/games/Ōkami/a.exe\"");
    assert_eq!(back.list().len(), 3);
}

#[test]
fn removing_what_was_added_restores_the_original_file() {
    let file = kit::shortcuts_file(&kit::awkward_shortcuts());
    let mut s = Shortcuts::parse(&file).unwrap();
    s.add(&new(0x9000_0000, "A"));
    assert!(s.remove(0x9000_0000));
    assert_eq!(s.to_bytes(), file);
}

#[test]
fn removing_from_the_middle_renumbers_later_entries() {
    let all = kit::awkward_shortcuts();
    let mut s = Shortcuts::parse(&kit::shortcuts_file(&all)).unwrap();
    assert!(s.remove(all[0].app_id));
    assert_eq!(s.to_bytes(), kit::shortcuts_file(&all[1..]));
}

#[test]
fn updating_one_field_changes_only_that_field() {
    let mut all = kit::awkward_shortcuts();
    let mut s = Shortcuts::parse(&kit::shortcuts_file(&all)).unwrap();
    assert!(s.set(all[0].app_id, Field::Name, "New name"));
    all[0].name = "New name".into();
    assert_eq!(s.to_bytes(), kit::shortcuts_file(&all));
}

#[test]
fn an_empty_or_new_file_gets_a_valid_first_entry() {
    let mut s = Shortcuts::parse(b"").unwrap();
    s.add(&new(0x9000_0000, "A"));
    let out = s.to_bytes();
    assert!(out.starts_with(b"\0shortcuts\0\x000\0\x02appid\0"));
    assert!(out.ends_with(&[8, 8, 8, 8]));
}

#[test]
fn damaged_shortcuts_are_refused() {
    let file = kit::shortcuts_file(&kit::awkward_shortcuts());
    assert!(Shortcuts::parse(&file[..file.len() / 2]).is_err());
    let mut trailing = file.clone();
    trailing.extend_from_slice(b"junk");
    assert!(Shortcuts::parse(&trailing).is_err());
    assert!(Shortcuts::parse(b"\0other\0\x08\x08").is_err());
    assert!(Shortcuts::parse(&[0x00].repeat(100_000)).is_err());
}

#[test]
fn reverting_undoes_our_change_and_keeps_later_ones() {
    let all = kit::awkward_shortcuts();
    let before = Shortcuts::parse(&kit::shortcuts_file(&all)).unwrap();
    let mut after = before.clone();
    after.add(&new(0x9000_0000, "Added"));
    after.set(all[0].app_id, Field::Name, "Renamed");
    after.remove(all[1].app_id);
    assert_eq!(after.reverted(&before, &after).list().len(), 2);
    // The user adds a game and renames one of ours before undoing.
    let mut current = after.clone();
    current.add(&new(0x9000_0009, "Later"));
    current.set(all[0].app_id, Field::Name, "My own name");
    let undone = current.reverted(&before, &after);
    let names: Vec<_> = undone.list().into_iter().map(|s| s.name).collect();
    assert_eq!(names, vec!["My own name", "Later", all[1].name.as_str()]);
}

#[test]
fn reverting_a_plain_addition_restores_the_exact_file() {
    let file = kit::shortcuts_file(&kit::awkward_shortcuts());
    let before = Shortcuts::parse(&file).unwrap();
    let mut after = before.clone();
    after.add(&new(0x9000_0000, "Added"));
    assert_eq!(after.reverted(&before, &after).to_bytes(), file);
}

// ---- config.vdf

#[test]
fn reverting_tools_skips_what_the_user_changed_since() {
    let before = kit::config_vdf(kit::MAPPING).into_bytes();
    let after = compat::set_tools(&before, &[(5, Some("a")), (6, Some("a")), (2_147_483_649, None)]).unwrap();
    let current = compat::set_tools(&after, &[(6, Some("mine")), (7, Some("new"))]).unwrap();
    let map = compat::tools(&compat::reverted(&current, &before, &after).unwrap()).unwrap();
    assert_eq!(map.get("5"), None);
    assert_eq!(map["6"], "mine");
    assert_eq!(map["7"], "new");
    assert_eq!(map["2147483649"], "GE-Proton10-1");
}

#[test]
fn a_tool_is_added_and_everything_else_stays_byte_for_byte() {
    let src = kit::config_vdf(kit::MAPPING);
    let out = compat::set_tools(src.as_bytes(), &[(3_000_000_000, Some("proton_experimental"))]).unwrap();
    let out = String::from_utf8(out).unwrap();
    let block = "\t\t\t\t\t\"3000000000\"\n\t\t\t\t\t{\n\t\t\t\t\t\t\"name\"\t\t\"proton_experimental\"\n\t\t\t\t\t\t\"config\"\t\t\"\"\n\t\t\t\t\t\t\"priority\"\t\t\"250\"\n\t\t\t\t\t}\n";
    assert!(out.contains(block), "{out}");
    assert_eq!(out.replace(block, ""), src);
}

#[test]
fn the_mapping_section_is_created_when_missing() {
    let src = kit::config_vdf("");
    let out = compat::set_tools(src.as_bytes(), &[(3_000_000_000, Some("proton_experimental"))]).unwrap();
    assert_eq!(compat::tools(&out).unwrap()["3000000000"], "proton_experimental");
    // Taking the entry out again leaves only the new, empty section behind.
    let text = String::from_utf8(compat::set_tools(&out, &[(3_000_000_000, None)]).unwrap()).unwrap();
    assert_eq!(text.replace("\t\t\t\t\"CompatToolMapping\"\n\t\t\t\t{\n\t\t\t\t}\n", ""), src);
}

#[test]
fn a_config_with_none_of_the_expected_path_gets_all_of_it() {
    for src in ["", "\"InstallConfigStore\"\n{\n}\n", "\"installconfigstore\" { \"software\" { } }"] {
        let out = compat::set_tools(src.as_bytes(), &[(2_147_483_650, Some("proton_9"))]).unwrap();
        assert_eq!(compat::tools(&out).unwrap()["2147483650"], "proton_9", "{src:?}");
    }
}

#[test]
fn keys_match_whatever_their_case() {
    let src = kit::config_vdf(kit::MAPPING).replace("CompatToolMapping", "compattoolmapping").replace("Valve", "valve");
    let out = compat::set_tools(src.as_bytes(), &[(3_000_000_000, Some("x"))]).unwrap();
    assert_eq!(compat::tools(&out).unwrap()["3000000000"], "x");
    assert_eq!(String::from_utf8(out).unwrap().to_lowercase().matches("compattoolmapping").count(), 1);
}

#[test]
fn changing_and_removing_an_existing_tool() {
    let src = kit::config_vdf(kit::MAPPING);
    let out = compat::set_tools(src.as_bytes(), &[(2_147_483_649, Some("proton_9"))]).unwrap();
    assert_eq!(String::from_utf8(out).unwrap(), src.replace("GE-Proton10-1", "proton_9"));
    let out = compat::set_tools(src.as_bytes(), &[(2_147_483_649, None)]).unwrap();
    let map = compat::tools(&out).unwrap();
    assert_eq!(map.len(), 1);
    assert_eq!(map["0"], "proton_9");
}

#[test]
fn windows_line_endings_are_kept() {
    let src = kit::config_vdf(kit::MAPPING).replace('\n', "\r\n");
    let out = String::from_utf8(compat::set_tools(src.as_bytes(), &[(3_000_000_000, Some("x"))]).unwrap()).unwrap();
    assert_eq!(out.matches('\n').count(), src.matches('\n').count() + 6);
    assert_eq!(out.matches('\n').count(), out.matches("\r\n").count());
}

#[test]
fn damaged_config_is_refused() {
    let src = kit::config_vdf(kit::MAPPING);
    for bad in [&src[..src.len() / 2], "\"a\"", "}", "\"a\" { \"b\" \"unfinished", "\"InstallConfigStore\" \"text\""] {
        assert!(compat::set_tools(bad.as_bytes(), &[(1, Some("x"))]).is_err(), "{bad:?}");
    }
}

#[test]
fn text_vdf_reads_comments_escapes_and_bare_words() {
    let doc = tvdf::parse(b"// hi\nroot { \"a\\\"b\" \"c\\\\d\" key value [$LINUX] }").unwrap();
    let root = tvdf::block(&doc, "ROOT").unwrap();
    assert_eq!(tvdf::text(root, "a\"b").unwrap(), "c\\d");
    assert_eq!(tvdf::text(root, "key").unwrap(), "value");
}

// ---- appinfo.vdf

#[test]
fn proton_versions_come_from_steams_own_list() {
    let mut r = BufReader::new(Cursor::new(kit::appinfo_v29()));
    let tools = appinfo::proton_tools(&mut r).unwrap();
    let stable = tools.iter().find(|t| t.aliases.iter().any(|a| a == "proton-stable")).unwrap();
    assert_eq!(
        (stable.name.as_str(), stable.display_name.as_str(), stable.app_id),
        ("proton_11", "Proton 11.0", Some(4_000_001))
    );
    assert!(tools.iter().any(|t| t.name == "proton_experimental" && t.app_id == Some(1_493_710)));
}

#[test]
fn the_split_proton_list_is_read_too() {
    let file = kit::appinfo_v42(&[
        (10, &[]),
        (891_390, &[("proton_experimental", "Proton Experimental", 1_493_710, "")]),
        (77, &[("proton_11", "Proton 11.0", 4_000_001, "proton-stable,proton-next")]),
    ]);
    let tools = appinfo::proton_tools(&mut BufReader::new(Cursor::new(file))).unwrap();
    let names: Vec<_> = tools.iter().map(|t| (t.name.as_str(), t.app_id)).collect();
    assert_eq!(names, vec![("proton_experimental", Some(1_493_710)), ("proton_11", Some(4_000_001))]);
    assert_eq!(tools[1].aliases, vec!["proton-stable", "proton-next"]);
}

// ---- .exe files

#[test]
fn version_info_is_read() {
    let exe = FakeExe::console().product("Ōkami").with("OriginalFilename", "x.exe").build();
    let info = pe::read(&mut Cursor::new(exe)).unwrap();
    assert_eq!(info.string("productname"), Some("Ōkami"));
    assert_eq!(info.string("OriginalFilename"), Some("x.exe"));
    assert_eq!(info.subsystem, pe::Subsystem::Console);
    assert!(!info.is_dll);
}

#[test]
fn an_exe_without_version_info_is_fine() {
    let info = pe::read(&mut Cursor::new(FakeExe::gui().build())).unwrap();
    assert_eq!(info.string("ProductName"), None);
    assert_eq!(info.subsystem, pe::Subsystem::Gui);
}

#[test]
fn files_that_are_not_windows_programs_are_refused() {
    for bytes in [&b""[..], b"MZ", b"#!/bin/sh\n", &[0u8; 4096]] {
        assert!(pe::read(&mut Cursor::new(bytes)).is_err());
    }
}

#[test]
fn a_programs_icons_come_largest_first_as_ico_files() {
    let exe = FakeExe::gui().product("Ox").icon(32, 32, b"small").icon(0, 32, b"large").icon(32, 8, b"dull").build();
    let icons = pe::icons(&mut Cursor::new(&exe)).unwrap();
    assert_eq!(icons.iter().map(|i| &i[22..]).collect::<Vec<_>>(), [&b"large"[..], b"small", b"dull"]);
    // One picture, as wide and high as 256, with 32 bits, 5 bytes long, right behind this.
    assert_eq!(icons[0][..22], [0, 0, 1, 0, 1, 0, 0, 0, 0, 0, 1, 0, 32, 0, 5, 0, 0, 0, 22, 0, 0, 0]);
    assert_eq!(pe::read(&mut Cursor::new(&exe)).unwrap().string("ProductName"), Some("Ox"));
}

#[test]
fn a_program_without_icons_has_none() {
    for exe in [FakeExe::gui().build(), FakeExe::gui().product("Ox").build()] {
        assert!(pe::icons(&mut Cursor::new(exe)).unwrap().is_empty());
    }
    assert!(pe::icons(&mut Cursor::new(b"#!/bin/sh")).is_err());
}

// ---- fuzzing: no input may crash a parser, and accepted input must round-trip.
// For a longer run: PROPTEST_CASES=300000 cargo test --release -p machinecove-core --test formats

proptest! {
    #![proptest_config(ProptestConfig { cases: ProptestConfig::default().cases.max(4000), failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn random_bytes_never_crash(bytes in proptest::collection::vec(any::<u8>(), 0..600)) {
        let _ = pe::read(&mut Cursor::new(&bytes));
        let _ = pe::icons(&mut Cursor::new(&bytes));
        let _ = appinfo::proton_tools(&mut BufReader::new(Cursor::new(&bytes)));
        let _ = compat::set_tools(&bytes, &[(5, Some("x"))]);
        if let Ok(doc) = bvdf::Document::parse(&bytes) {
            prop_assert_eq!(doc.to_bytes(), bytes);
        }
    }

    #[test]
    fn damaged_real_files_never_crash(at in any::<prop::sample::Index>(), b in any::<u8>(), cut in any::<prop::sample::Index>(), truncate in any::<bool>()) {
        let hurt = |mut v: Vec<u8>| {
            let i = at.index(v.len());
            v[i] = b;
            if truncate { v.truncate(cut.index(v.len())); }
            v
        };
        let _ = pe::read(&mut Cursor::new(hurt(FakeExe::gui().product("Some Game").build())));
        let _ = pe::icons(&mut Cursor::new(hurt(FakeExe::gui().icon(32, 32, b"small").icon(0, 32, b"large").build())));
        let _ = appinfo::proton_tools(&mut BufReader::new(Cursor::new(hurt(kit::appinfo_v29()))));
        let split = kit::appinfo_v42(&[(891_390, &[("proton_11", "Proton 11.0", 1, "a,b")])]);
        let _ = appinfo::proton_tools(&mut BufReader::new(Cursor::new(hurt(split))));
        let _ = compat::set_tools(&hurt(kit::config_vdf(kit::MAPPING).into_bytes()), &[(5, Some("x")), (2_147_483_649, None)]);
        let file = hurt(kit::shortcuts_file(&kit::awkward_shortcuts()));
        prop_assume!(!file.is_empty()); // an empty file is a new list, so it does gain bytes
        if let Ok(s) = Shortcuts::parse(&file) {
            prop_assert_eq!(s.to_bytes(), file);
        }
    }

    #[test]
    fn any_title_and_path_survive_shortcuts(name in "[^\0]{0,40}", path in "[^\0\"]{1,60}") {
        let mut s = Shortcuts::parse(b"").unwrap();
        let mut n = new(0x8123_4567, "x");
        n.name = name.clone();
        n.exe = format!("\"{path}\"");
        s.add(&n);
        let back = Shortcuts::parse(&s.to_bytes()).unwrap();
        prop_assert_eq!(&back.list()[0].name, &name);
        prop_assert_eq!(&back.list()[0].exe, &n.exe);
    }
}
