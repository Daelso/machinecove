#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::compat;
use machinecove_core::shortcuts::{Field, Shortcuts};
use machinecove_engine::library::Library;
use machinecove_engine::plan::{Change, Choice, Options, Plan, Status, TakeOver, plan};
use machinecove_engine::scan::{ScanOptions, scan};
use machinecove_engine::steam::Steam;
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, ForeignShortcut, RECENT_USER, write};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

struct World {
    _dir: tempfile::TempDir,
    games: PathBuf,
    fake: FakeSteam,
    library: Library,
    options: Options,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("My Games");
        kit::ffrs(&games).unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        Self { games, fake, library: Library::default(), options: Options::default(), _dir: dir }
    }

    fn add(&self, name: &str) -> PathBuf {
        let exe = self.games.join(name).join("play.exe");
        write(&exe, FakeExe::gui().product(name).build()).unwrap();
        exe
    }

    fn plan(&self) -> Plan {
        self.plan_for(RECENT_USER)
    }

    fn plan_for(&self, user: u32) -> Plan {
        let steam = Steam::open(&self.fake.root).unwrap();
        let found =
            scan(std::slice::from_ref(&self.games), &ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() });
        plan(&steam, user, &self.library, &found, &self.options).unwrap()
    }

    /// Stands in for the real writer, which has its own tests.
    fn apply(&mut self) -> Plan {
        let plan = self.plan();
        fs::write(self.fake.shortcuts(RECENT_USER), &plan.shortcuts.after).unwrap();
        fs::write(self.fake.config(), &plan.config.after).unwrap();
        self.library = plan.library.clone();
        plan
    }

    fn shortcuts(&self) -> Shortcuts {
        Shortcuts::parse(&fs::read(self.fake.shortcuts(RECENT_USER)).unwrap()).unwrap()
    }

    fn named(&self, name: &str) -> Vec<machinecove_core::shortcuts::Shortcut> {
        self.shortcuts().list().into_iter().filter(|s| s.name == name).collect()
    }
}

const FFR: &str = "FINAL FANTASY RESONANCE";

#[test]
fn a_new_game_gets_a_shortcut_and_proton_experimental() {
    let mut w = World::new();
    let plan = w.apply();
    assert_eq!(plan.changes.len(), 1, "{:#?}", plan.changes);
    let s = &w.named(FFR)[0];
    let folder = w.games.join(FFR);
    assert_eq!(s.exe, format!("\"{}\"", folder.join("FFRS.exe").display()));
    assert_eq!(s.start_dir, format!("\"{}\"", folder.display()));
    let config = fs::read(w.fake.config()).unwrap();
    assert_eq!(compat::tools(&config).unwrap()[&s.app_id.to_string()], "proton_experimental");
}

#[test]
fn other_tools_entries_are_untouched() {
    let mut w = World::new();
    let before = w.shortcuts().list();
    w.apply();
    assert_eq!(w.shortcuts().list()[..before.len()], before[..]);
}

#[test]
fn applying_twice_changes_nothing_more() {
    let mut w = World::new();
    w.add("Moon Quest");
    w.apply();
    let again = w.plan();
    assert_eq!(again.changes, vec![]);
    assert_eq!(again.shortcuts.before, again.shortcuts.after);
    assert_eq!(again.config.before, again.config.after);
}

#[test]
fn a_rescan_adds_only_the_new_game() {
    let mut w = World::new();
    w.apply();
    w.add("Moon Quest");
    let plan = w.apply();
    assert!(matches!(plan.changes.as_slice(), [Change::Add { title, .. }] if title == "Moon Quest"));
    assert_eq!(w.named(FFR).len(), 1);
}

#[test]
fn an_older_shortcut_gets_its_icon_once_but_never_instead_of_the_users() {
    let icon = |w: &World| w.named(FFR)[0].icon.clone();
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    let ours = icon(&w);
    assert!(ours.ends_with(&format!("userdata/{RECENT_USER}/config/grid/{id}_icon.png")), "{ours}");

    // As a version without icons left it.
    let set = |w: &World, to: &str| {
        let mut list = w.shortcuts();
        assert!(list.set(id, Field::Icon, to));
        fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    };
    let forget = |w: &mut World| w.library.games[0].written.get_mut(&RECENT_USER).unwrap().icon.clear();
    set(&w, "");
    forget(&mut w);
    let plan = w.apply();
    assert!(
        matches!(&plan.changes[..], [Change::Update { field: Field::Icon, to, .. }] if *to == ours),
        "{:#?}",
        plan.changes
    );
    assert_eq!((icon(&w), w.plan().changes), (ours, vec![]));

    for theirs in ["/home/deck/mine.png", ""] {
        set(&w, theirs);
        assert_eq!(w.plan().changes, vec![], "changed or cleared by the user");
    }
    set(&w, "/home/deck/mine.png");
    forget(&mut w);
    assert_eq!(w.plan().changes, vec![], "set before there were icons");
}

#[test]
fn a_list_of_games_from_an_older_version_still_loads() {
    let mut w = World::new();
    w.apply();
    let mut old: serde_json::Value = serde_json::from_slice(&w.library.to_bytes().unwrap()).unwrap();
    let written = &mut old["games"][0]["written"][RECENT_USER.to_string()];
    assert!(written.as_object_mut().unwrap().remove("icon").is_some());
    let loaded = Library::parse(old.to_string().as_bytes(), Path::new("library.json")).unwrap();
    assert_eq!(loaded.games[0].written[&RECENT_USER].icon, "");
}

#[test]
fn renaming_keeps_the_app_id() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    w.library.games[0].title_edit = Some("FF Resonance".into());
    w.apply();
    assert_eq!(w.named("FF Resonance")[0].app_id, id);
    assert!(w.named(FFR).is_empty());
}

#[test]
fn a_moved_game_keeps_its_app_id() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    fs::create_dir_all(w.games.join("RPGs/Other")).unwrap();
    fs::rename(w.games.join(FFR), w.games.join("Final Fantasy Resonance v1.1")).unwrap();
    let plan = w.apply();
    assert!(!plan.changes.iter().any(|c| matches!(c, Change::Add { .. })), "{:#?}", plan.changes);
    let s = &w.named(FFR)[0];
    assert_eq!(s.app_id, id);
    assert!(s.exe.contains("v1.1"));
}

#[test]
fn edits_made_in_steam_are_kept() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    let mut s = w.shortcuts();
    s.set(id, machinecove_core::shortcuts::Field::Name, "My name");
    fs::write(w.fake.shortcuts(RECENT_USER), s.to_bytes()).unwrap();
    let config = compat::set_tools(&fs::read(w.fake.config()).unwrap(), &[(id, Some("proton_9"))]).unwrap();
    fs::write(w.fake.config(), config).unwrap();
    w.options.tool = "GE-Proton10-1".into();
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn a_shortcut_deleted_in_steam_stays_deleted_unless_asked() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    let mut s = w.shortcuts();
    s.remove(id);
    fs::write(w.fake.shortcuts(RECENT_USER), s.to_bytes()).unwrap();
    assert_eq!(w.plan().changes, vec![]);
    w.options.add_back = true;
    w.apply();
    assert_eq!(w.named(FFR)[0].app_id, id);
}

fn by_hand(w: &World, exe: &Path) {
    let mut all = kit::awkward_shortcuts();
    all.push(ForeignShortcut {
        app_id: 0x9999_0001,
        name: "ffrs".into(),
        exe: format!("\"{}\"", exe.display()),
        ..Default::default()
    });
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&all)).unwrap();
}

#[test]
fn a_hand_added_game_is_never_duplicated() {
    let w = World::new();
    by_hand(&w, &w.games.join(FFR).join("FFRS.exe"));
    let plan = w.plan();
    assert_eq!(plan.changes, vec![]);
    assert!(plan.notes.iter().any(|n| n.text.contains("already in Steam")), "{:#?}", plan.notes);
}

#[test]
fn taking_over_keeps_the_id_and_name_and_sets_proton() {
    let mut w = World::new();
    by_hand(&w, &w.games.join(FFR).join("FFRS.exe"));
    w.options.take_over = TakeOver::All;
    let plan = w.apply();
    assert!(
        matches!(
            plan.changes.as_slice(),
            [
                Change::TakeOver { app_id: 0x9999_0001, .. },
                Change::Update { field: Field::Icon, .. },
                Change::SetTool { app_id: 0x9999_0001, .. }
            ]
        ),
        "{:#?}",
        plan.changes
    );
    assert_eq!(w.named("ffrs")[0].app_id, 0x9999_0001);
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn taking_over_replaces_steams_default_name_but_keeps_the_id_and_proton() {
    let mut w = World::new();
    let exe = format!("\"{}\"", w.games.join(FFR).join("FFRS.exe").display());
    let entry = ForeignShortcut { app_id: 0x9999_0001, name: "FFRS.exe".into(), exe, ..Default::default() };
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&[entry])).unwrap();
    // A version that is no longer installed is still the user's choice, and must not stop the plan.
    let config =
        compat::set_tools(&fs::read(w.fake.config()).unwrap(), &[(0x9999_0001, Some("GE-Proton7-1"))]).unwrap();
    fs::write(w.fake.config(), &config).unwrap();
    w.options.take_over = TakeOver::All;
    let plan = w.apply();
    assert!(
        matches!(plan.changes.as_slice(),
            [Change::TakeOver { .. }, Change::Update { to, .. }, Change::Update { field: Field::Icon, .. }] if to == FFR),
        "{:#?}",
        plan.changes
    );
    assert_eq!(w.named(FFR)[0].app_id, 0x9999_0001);
    assert_eq!(fs::read(w.fake.config()).unwrap(), config);
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn arguments_in_a_hand_made_shortcut_survive_rescans_and_moves() {
    let mut w = World::new();
    let folder = w.games.join(FFR);
    let mut all = kit::awkward_shortcuts();
    let exe = format!("\"{}\" -windowed", folder.join("FFRS.exe").display());
    all.push(ForeignShortcut { app_id: 0x9999_0001, name: "ffrs".into(), exe: exe.clone(), ..Default::default() });
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&all)).unwrap();
    w.options.take_over = TakeOver::All;
    w.apply();
    assert_eq!(w.plan().changes, vec![]);
    assert_eq!(w.named("ffrs")[0].exe, exe);
    fs::rename(&folder, w.games.join("Final Fantasy Resonance v1.1")).unwrap();
    w.apply();
    let moved = &w.named("ffrs")[0].exe;
    assert!(moved.contains("v1.1") && moved.ends_with("FFRS.exe\" -windowed"), "{moved}");
}

#[test]
fn missing_games_are_removed_only_on_request() {
    let mut w = World::new();
    let before = fs::read(w.fake.shortcuts(RECENT_USER)).unwrap();
    w.apply();
    fs::remove_dir_all(w.games.join(FFR)).unwrap();
    let plan = w.plan();
    assert_eq!(plan.changes, vec![]);
    assert!(plan.notes.iter().any(|n| n.text.contains("missing")));
    w.options.remove_missing = true;
    w.apply();
    assert_eq!(fs::read(w.fake.shortcuts(RECENT_USER)).unwrap(), before);
    assert!(w.library.games.is_empty());
}

#[test]
fn an_unplugged_sd_card_removes_nothing() {
    let mut w = World::new();
    w.apply();
    fs::remove_dir_all(&w.games).unwrap();
    w.options.remove_missing = true;
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn uncertain_games_wait_for_a_yes() {
    let mut w = World::new();
    write(w.games.join("Collection/alpha.exe"), FakeExe::gui().build()).unwrap();
    write(w.games.join("Collection/beta.exe"), FakeExe::gui().build()).unwrap();
    assert_eq!(w.plan().changes.len(), 1);
    w.options.include_uncertain = true;
    assert_eq!(w.plan().changes.len(), 2);
}

#[test]
fn proton_can_be_named_by_alias_or_display_name_and_must_exist() {
    let mut w = World::new();
    for (asked, name) in
        [("proton-stable", "proton_11"), ("Proton 9.0", "proton_9"), ("ge-proton10-1", "GE-Proton10-1")]
    {
        w.options.tool = asked.into();
        assert!(matches!(&w.plan().changes[0], Change::Add { tool, .. } if tool == name), "{asked}");
    }
    let steam = Steam::open(&w.fake.root).unwrap();
    w.options.tool = "proton_nope".into();
    assert!(plan(&steam, RECENT_USER, &w.library, &[], &w.options).is_err());
}

#[test]
fn a_proton_version_that_is_not_installed_is_a_problem() {
    let mut w = World::new();
    assert_eq!(w.plan().problems, Vec::<String>::new());
    w.options.tool = "proton_9".into();
    let problems = w.plan().problems;
    assert!(problems.iter().any(|p| p.contains("Proton 9.0") && p.contains("steam://install/2805730")), "{problems:?}");
}

#[test]
fn older_steam_versions_keep_the_proton_list_in_one_file() {
    let mut w = World::new();
    fs::remove_dir_all(w.fake.root.join("appcache/appinfo")).unwrap();
    write(w.fake.root.join("appcache/appinfo.vdf"), kit::appinfo_v29()).unwrap();
    w.options.tool = "proton-stable".into();
    assert!(matches!(&w.plan().changes[0], Change::Add { tool, .. } if tool == "proton_11"));
}

#[test]
fn a_damaged_file_stops_everything() {
    let w = World::new();
    let steam = Steam::open(&w.fake.root).unwrap();
    fs::write(w.fake.shortcuts(RECENT_USER), b"\0shortcuts\0\0broken").unwrap();
    assert!(plan(&steam, RECENT_USER, &w.library, &[], &w.options).is_err());
}

#[test]
fn paths_that_could_run_as_a_command_are_not_added() {
    let mut w = World::new();
    w.options.include_uncertain = true;
    let bad =
        ["The \"Best\" Game", "Game $(touch x)", "Game $HOME", "Game `id`", "Game\\", "Game\nTwo", "Game\u{1b}[2J"];
    for name in bad {
        w.add(name);
    }
    for fine in ["Bob's Game; & | < > * ? #1 (50%!)", "東方紅魔郷"] {
        w.add(fine);
    }
    let plan = w.plan();
    assert_eq!(plan.changes.len(), 3, "{:#?}", plan.changes);
    assert_eq!(
        plan.notes.iter().filter(|n| n.text.contains("rename the folder")).count(),
        bad.len(),
        "{:#?}",
        plan.notes
    );
}

#[test]
fn accounts_are_listed_with_the_most_recent_first() {
    let w = World::new();
    let users = Steam::open(&w.fake.root).unwrap().users().unwrap();
    let names: Vec<_> = users.iter().map(|u| (u.id, u.name.as_str())).collect();
    assert_eq!(names, vec![(RECENT_USER, "Captain"), (kit::OTHER_USER, "Other Player")]);
}

#[test]
fn a_second_account_shares_the_same_app_id() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    let steam = Steam::open(&w.fake.root).unwrap();
    let found = scan(std::slice::from_ref(&w.games), &ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() });
    let plan = plan(&steam, kit::OTHER_USER, &w.library, &found, &w.options).unwrap();
    assert!(matches!(plan.changes.as_slice(), [Change::Add { app_id, .. }] if *app_id == id), "{:#?}", plan.changes);
}

#[test]
fn the_library_file_survives_a_round_trip_and_refuses_damage() {
    let mut w = World::new();
    w.apply();
    let path = w.games.join("lib/library.json");
    w.library.save(&path).unwrap();
    assert_eq!(Library::load(&path).unwrap(), w.library);
    fs::write(&path, "{ nope").unwrap();
    assert!(Library::load(&path).is_err());
    assert_eq!(Library::load(&w.games.join("none.json")).unwrap(), Library::default());
}

// ---- the user's choices for one game, and what the window shows

fn status(plan: &Plan, title: &str) -> Status {
    plan.games.iter().find(|g| g.title == title).unwrap_or_else(|| panic!("{title}: {:#?}", plan.games)).status.clone()
}

#[test]
fn choices_for_a_new_game_are_used_and_remembered() {
    let mut w = World::new();
    let other = w.games.join(FFR).join("FFRS/Binaries/Win64/FFRS-Win64-Shipping.exe");
    let choice = Choice {
        title: Some("FF Res".into()),
        exe: Some(other.clone()),
        tool: Some("GE-Proton10-1".into()),
        include: None,
        ..Choice::default()
    };
    w.options.choices.insert(w.games.join(FFR), choice);
    let plan = w.apply();
    assert!(matches!(&plan.changes[..], [Change::Add { title, exe, tool, .. }]
        if title == "FF Res" && *exe == format!("\"{}\"", other.display()) && tool == "GE-Proton10-1"));
    assert_eq!(w.plan().changes, vec![]);
    // Without the list of choices, the library still knows them.
    w.options.choices.clear();
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn choices_for_a_game_in_steam_change_it_and_keep_its_id() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    let choice = Choice { title: Some("Resonance".into()), tool: Some("GE-Proton10-1".into()), ..Choice::default() };
    w.options.choices.insert(w.games.join(FFR), choice);
    let plan = w.apply();
    assert_eq!(plan.changes.len(), 2, "{:#?}", plan.changes);
    assert_eq!(w.named("Resonance")[0].app_id, id);
    let map = compat::tools(&fs::read(w.fake.config()).unwrap()).unwrap();
    assert_eq!(map[&id.to_string()], "GE-Proton10-1");
}

#[test]
fn a_game_can_be_left_out_or_included_against_the_odds() {
    let mut w = World::new();
    write(w.games.join("Two Doors/north.exe"), FakeExe::gui().build()).unwrap();
    write(w.games.join("Two Doors/south.exe"), FakeExe::gui().build()).unwrap();
    let plan = w.plan();
    assert_eq!(status(&plan, FFR), Status::New);
    assert!(matches!(status(&plan, "Two Doors"), Status::Unsure(_)));
    assert_eq!(plan.changes.len(), 1);
    let include = |yes| Choice { include: Some(yes), ..Choice::default() };
    w.options.choices.insert(w.games.join(FFR), include(false));
    w.options.choices.insert(w.games.join("Two Doors"), include(true));
    let plan = w.plan();
    assert_eq!(status(&plan, FFR), Status::LeftOut);
    assert!(matches!(&plan.changes[..], [Change::Add { title, .. }] if title == "Two Doors"), "{:#?}", plan.changes);
}

#[test]
fn a_game_removed_in_steam_can_be_included_again() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    assert_eq!(status(&w.plan(), FFR), Status::InSteam(id));
    let mut list = Shortcuts::parse(&fs::read(w.fake.shortcuts(RECENT_USER)).unwrap()).unwrap();
    list.remove(id);
    fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    assert_eq!(status(&w.plan(), FFR), Status::Removed);
    assert_eq!(w.plan().changes, vec![]);
    w.options.choices.insert(w.games.join(FFR), Choice { include: Some(true), ..Choice::default() });
    assert!(matches!(&w.plan().changes[..], [Change::Add { app_id, .. }] if *app_id == id));
}

#[test]
fn a_shortcut_made_by_hand_is_taken_over_only_when_included() {
    let mut w = World::new();
    let exe = format!("\"{}\"", w.games.join(FFR).join("FFRS.exe").display());
    let entry = ForeignShortcut { app_id: 0x9999_0001, name: "Mine".into(), exe, ..Default::default() };
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&[entry])).unwrap();
    let plan = w.plan();
    assert!(plan.changes.is_empty());
    assert_eq!(plan.games[0].status, Status::ByHand(0x9999_0001));
    w.options.choices.insert(w.games.join(FFR), Choice { include: Some(true), ..Choice::default() });
    assert!(matches!(&w.plan().changes[0], Change::TakeOver { app_id: 0x9999_0001, .. }));
}

#[test]
fn games_that_are_not_ready_say_why() {
    let w = World::new();
    write(w.games.join("Star Harbour/world.pak.filepart"), "x").unwrap();
    write(w.games.join("Bad $(x)/play.exe"), FakeExe::gui().build()).unwrap();
    let plan = w.plan();
    assert!(matches!(status(&plan, "Star Harbour"), Status::NotReady(why) if why.contains("copying")));
    assert!(plan.games.iter().any(|g| matches!(&g.status, Status::NotReady(why) if why.contains("rename"))));
}

#[test]
fn a_game_in_steam_can_be_taken_out_and_put_back_with_the_same_id() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    w.options.choices.insert(w.games.join(FFR), Choice { include: Some(false), ..Choice::default() });
    let plan = w.apply();
    assert!(matches!(&plan.changes[..], [Change::Remove { app_id, .. }] if *app_id == id), "{:#?}", plan.changes);
    assert_eq!(w.named(FFR), vec![]);
    let map = compat::tools(&fs::read(w.fake.config()).unwrap()).unwrap();
    assert!(!map.contains_key(&id.to_string()));
    let plan = w.plan();
    assert_eq!((status(&plan, FFR), plan.changes.len()), (Status::LeftOut, 0));

    w.options.choices.insert(w.games.join(FFR), Choice { include: Some(true), ..Choice::default() });
    w.apply();
    assert_eq!(w.named(FFR)[0].app_id, id);
    let map = compat::tools(&fs::read(w.fake.config()).unwrap()).unwrap();
    assert_eq!(map[&id.to_string()], "proton_experimental");
}

#[test]
fn a_game_in_steam_stays_there_while_its_files_change() {
    let mut w = World::new();
    w.apply();
    let id = w.named(FFR)[0].app_id;
    write(w.games.join(FFR).join("patch.pak.filepart"), "x").unwrap();
    let plan = w.plan();
    assert_eq!((status(&plan, FFR), plan.changes.len()), (Status::InSteam(id), 0));
    assert!(plan.games[0].included);
}

// ---- launch options

fn launch(plan: &Plan) -> (String, bool) {
    let game = plan.games.iter().find(|g| g.place.ends_with(FFR)).unwrap();
    (game.launch.line.clone(), game.launch.is_theirs)
}

fn with_launch(line: &str) -> Choice {
    Choice { launch: Some(line.into()), ..Choice::default() }
}

#[test]
fn launch_options_are_written_changed_and_taken_away() {
    let mut w = World::new();
    let place = w.games.join(FFR);
    assert_eq!(launch(&w.plan()), (String::new(), false));
    w.options.choices.insert(place.clone(), with_launch("PROTON_LOG=1 %command%"));
    let plan = w.apply();
    assert!(
        matches!(&plan.changes[..], [Change::Add { launch_options, .. }] if launch_options == "PROTON_LOG=1 %command%")
    );
    assert_eq!(launch(&plan), ("PROTON_LOG=1 %command%".into(), false));
    assert_eq!(w.named(FFR)[0].launch_options, "PROTON_LOG=1 %command%");
    // The library remembers them, also when the folder moves.
    w.options.choices.clear();
    assert_eq!(w.plan().changes, vec![]);
    let moved = w.games.join("Final Fantasy Resonance v1.1");
    fs::rename(&place, &moved).unwrap();
    w.apply();
    assert_eq!(w.named(FFR)[0].launch_options, "PROTON_LOG=1 %command%");
    // Empty is a choice too.
    w.options.choices.insert(moved, with_launch(""));
    let plan = w.apply();
    assert!(
        matches!(&plan.changes[..], [Change::Update { field: Field::LaunchOptions, to, .. }] if to.is_empty()),
        "{:#?}",
        plan.changes
    );
    assert_eq!(w.named(FFR)[0].launch_options, "");
}

#[test]
fn launch_options_set_in_steam_are_shown_and_stay() {
    let mut w = World::new();
    w.apply();
    let mut list = w.shortcuts();
    assert!(list.set(w.named(FFR)[0].app_id, Field::LaunchOptions, "-mine"));
    fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    assert_eq!(launch(&w.plan()), ("-mine".into(), true));
    w.options.choices.insert(w.games.join(FFR), with_launch("-windowed"));
    let plan = w.plan();
    assert_eq!((plan.changes.len(), launch(&plan)), (0, ("-mine".into(), true)));
}

#[test]
fn a_shortcut_that_is_taken_over_keeps_its_launch_options_until_they_are_changed_here() {
    let mut w = World::new();
    by_hand(&w, &w.games.join(FFR).join("FFRS.exe"));
    let mut list = w.shortcuts();
    let id = list.list().last().unwrap().app_id;
    assert!(list.set(id, Field::LaunchOptions, "-old"));
    fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    assert_eq!(launch(&w.plan()), ("-old".into(), false));

    let include = Choice { include: Some(true), ..Choice::default() };
    w.options.choices.insert(w.games.join(FFR), include);
    assert_eq!(launch(&w.apply()), ("-old".into(), false));
    let now = |w: &World| w.shortcuts().list().into_iter().find(|s| s.app_id == id).unwrap().launch_options;
    assert_eq!(now(&w), "-old");
    w.options.choices.insert(w.games.join(FFR), with_launch("-old -windowed"));
    w.apply();
    assert_eq!(now(&w), "-old -windowed");
}

// ---- games with GOG's notes

const DOSBOX: &str = "DOSBOX/DOSBox.exe";
const ARGUMENTS: &str = r#"-conf "..\old cave.conf" -c exit"#;
const FOR_STEAM: &str = r"-conf '..\old cave.conf' -c exit";

impl World {
    /// The only game: one from GOG that starts through DOSBox, with a second program.
    fn with_dosbox() -> (Self, PathBuf) {
        let w = Self::new();
        fs::remove_dir_all(w.games.join(FFR)).unwrap();
        let place = w.dosbox("Old Cave");
        (w, place)
    }

    fn dosbox(&self, name: &str) -> PathBuf {
        let place = self.games.join(name);
        write(place.join(DOSBOX), FakeExe::gui().product("DOSBox").build()).unwrap();
        write(place.join("DATA/play.exe"), FakeExe::gui().build()).unwrap();
        gog_says(&place, DOSBOX, "DATA", ARGUMENTS);
        place
    }

    /// Program, start folder and launch options of the only shortcut with this name.
    fn starts(&self, name: &str) -> (String, String, String) {
        let [s] = &self.named(name)[..] else { panic!("{:#?}", self.shortcuts().list()) };
        (s.exe.clone(), s.start_dir.clone(), s.launch_options.clone())
    }
}

fn gog_says(place: &Path, program: &str, start: &str, arguments: &str) {
    let text = kit::gog_notes("The Old Cave", "1000000001", "1000000001", Some((program, start, arguments)));
    write(place.join("goggame-1000000001.info"), text).unwrap();
}

fn in_steam(program: &Path, start: &Path, options: &str) -> (String, String, String) {
    (format!("\"{}\"", program.display()), format!("\"{}\"", start.display()), options.into())
}

fn with_exe(exe: PathBuf) -> Choice {
    Choice { exe: Some(exe), ..Choice::default() }
}

#[test]
fn a_new_game_starts_as_gog_starts_it() {
    let (mut w, place) = World::with_dosbox();
    let plan = w.apply();
    assert_eq!(plan.games[0].status, Status::New);
    assert_eq!(plan.games[0].launch.line, FOR_STEAM);
    assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &place.join("DATA"), FOR_STEAM));
    let again = w.plan();
    assert_eq!((again.changes.len(), again.games[0].launch.line.as_str()), (0, FOR_STEAM));

    // Another account gets the same.
    let other = w.plan_for(kit::OTHER_USER);
    assert!(
        matches!(&other.changes[..], [Change::Add { start_dir, launch_options, .. }]
            if launch_options == FOR_STEAM && *start_dir == format!("\"{}\"", place.join("DATA").display())),
        "{:#?}",
        other.changes
    );
    // The library on the disk remembers all of it.
    let kept = Library::parse(&w.library.to_bytes().unwrap(), Path::new("library.json")).unwrap();
    assert_eq!(kept, w.library);
}

#[test]
fn a_game_can_start_in_its_own_folder_or_in_that_of_its_program() {
    for (start, want) in [(".", ""), ("", "DOSBOX"), ("$HOME", "DOSBOX")] {
        let (mut w, place) = World::with_dosbox();
        fs::create_dir(place.join("$HOME")).unwrap();
        gog_says(&place, DOSBOX, start, "");
        w.apply();
        let folder = if want.is_empty() { place.clone() } else { place.join(want) };
        assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &folder, ""), "{start}");
    }
}

#[test]
fn the_users_launch_options_win_over_gogs() {
    for line in ["PROTON_LOG=1 %command%", ""] {
        let (mut w, place) = World::with_dosbox();
        w.options.choices.insert(place.clone(), with_launch(line));
        assert_eq!(w.apply().games[0].launch.line, line);
        assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &place.join("DATA"), line));

        // The same for a game that has GOG's already.
        let (mut w, place) = World::with_dosbox();
        w.apply();
        w.options.choices.insert(place.clone(), with_launch(line));
        assert_eq!(w.apply().changes.len(), 1);
        w.options.choices.clear();
        assert_eq!(w.plan().changes, vec![]);
        assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &place.join("DATA"), line));
    }
}

#[test]
fn another_program_gets_neither_gogs_folder_nor_gogs_arguments() {
    let (mut w, place) = World::with_dosbox();
    let other = place.join("DATA/play.exe");
    gog_says(&place, DOSBOX, ".", ARGUMENTS);
    let by_user = in_steam(&other, &place.join("DATA"), "");
    let by_gog = in_steam(&place.join(DOSBOX), &place, FOR_STEAM);
    w.options.choices.insert(place.clone(), with_exe(other.clone()));
    assert_eq!(w.plan().games[0].launch.line, "");
    w.apply();
    assert_eq!(w.starts("The Old Cave"), by_user);
    // Back to GOG's own, and away again.
    w.options.choices.insert(place.clone(), with_exe(place.join(DOSBOX)));
    w.apply();
    assert_eq!(w.starts("The Old Cave"), by_gog);
    w.options.choices.insert(place, with_exe(other));
    assert_eq!(w.apply().games[0].launch.line, "");
    assert_eq!(w.starts("The Old Cave"), by_user);
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn arguments_that_cannot_be_passed_on_wait_for_a_yes() {
    let (mut w, place) = World::with_dosbox();
    gog_says(&place, DOSBOX, "DATA", "-x %command%");
    let plan = w.plan();
    assert!(matches!(&plan.games[0].status, Status::Unsure(why) if why.contains("GOG")), "{:#?}", plan.games);
    assert_eq!(plan.changes, vec![]);
    w.options.choices.insert(place.clone(), Choice { include: Some(true), ..Choice::default() });
    w.apply();
    assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &place.join("DATA"), ""));
}

#[test]
fn a_moved_game_keeps_gogs_start_folder_and_a_start_folder_changed_in_steam_stays() {
    let (mut w, place) = World::with_dosbox();
    w.apply();
    let id = w.named("The Old Cave")[0].app_id;
    let moved = w.games.join("Old Cave v1.1");
    fs::rename(&place, &moved).unwrap();
    w.apply();
    assert_eq!(w.named("The Old Cave")[0].app_id, id);
    assert_eq!(w.starts("The Old Cave"), in_steam(&moved.join(DOSBOX), &moved.join("DATA"), FOR_STEAM));

    let mut list = w.shortcuts();
    assert!(list.set(id, Field::StartDir, "\"/mine\""));
    fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    assert_eq!(w.plan().changes, vec![]);
}

#[test]
fn a_game_whose_program_moved_follows_gogs_new_notes() {
    let (mut w, place) = World::with_dosbox();
    w.apply();
    fs::rename(place.join("DOSBOX"), place.join("BOX")).unwrap();
    gog_says(&place, "BOX/DOSBox.exe", ".", "-new");
    w.apply();
    assert_eq!(w.starts("The Old Cave"), in_steam(&place.join("BOX/DOSBox.exe"), &place, "-new"));

    // But the user's own launch options stay.
    w.options.choices.insert(place.clone(), with_launch(""));
    w.apply();
    w.options.choices.clear();
    fs::rename(place.join("BOX"), place.join("DOSBOX")).unwrap();
    gog_says(&place, DOSBOX, "DATA", ARGUMENTS);
    w.apply();
    assert_eq!(w.starts("The Old Cave"), in_steam(&place.join(DOSBOX), &place.join("DATA"), ""));
}

/// The list as 0.6.0 wrote it, for a game with this program that it added.
fn added_by_0_6(w: &mut World, place: &Path, program: &str) -> u32 {
    let (exe, id) = (place.join(program), 0x8123_4567);
    let folder = exe.parent().unwrap().display().to_string();
    let icon = w.fake.root.join(format!("userdata/{RECENT_USER}/config/grid/{id}_icon.png"));
    let (quoted, start) = (format!("\"{}\"", exe.display()), format!("\"{folder}\""));
    let mut list = w.shortcuts();
    list.add(&machinecove_core::shortcuts::NewShortcut {
        app_id: id,
        name: "Old Cave".into(),
        exe: quoted.clone(),
        start_dir: start.clone(),
        icon: icon.display().to_string(),
        launch_options: String::new(),
    });
    fs::write(w.fake.shortcuts(RECENT_USER), list.to_bytes()).unwrap();
    let config = compat::set_tools(&fs::read(w.fake.config()).unwrap(), &[(id, Some("proton_experimental"))]).unwrap();
    fs::write(w.fake.config(), config).unwrap();
    let library = serde_json::json!({ "version": 1, "last_user": RECENT_USER, "games": [{
        "app_id": id, "place": place, "exe": exe, "exe_size": exe.metadata().unwrap().len(),
        "product": program.ends_with(DOSBOX).then_some("DOSBox"),
        "title": "Old Cave", "launch_options": "", "title_edit": null, "exe_edit": null, "tool_edit": null,
        "excluded": false, "tool_written": "proton_experimental",
        "written": { RECENT_USER.to_string(): {
            "name": "Old Cave", "exe": quoted, "start_dir": start, "launch_options": "", "icon": icon } }
    }] });
    w.library = Library::parse(library.to_string().as_bytes(), Path::new("library.json")).unwrap();
    id
}

#[test]
fn a_game_added_by_0_6_does_not_change_at_all() {
    // Whether it was added with the program GOG names or with another one.
    for program in [DOSBOX, "DATA/play.exe"] {
        let (mut w, place) = World::with_dosbox();
        let id = added_by_0_6(&mut w, &place, program);
        let plan = w.plan();
        assert_eq!((plan.changes.clone(), &plan.library), (vec![], &w.library), "{program}");
        assert_eq!(plan.shortcuts.before, plan.shortcuts.after);
        assert_eq!(plan.config.before, plan.config.after);
        let game = &plan.games[0];
        assert_eq!((game.status.clone(), game.title.as_str()), (Status::InSteam(id), "Old Cave"));
        assert_eq!((game.exe.clone(), game.launch.line.as_str()), (Some(place.join(program)), ""));

        // Moved, it is still the same game with the same program.
        let moved = w.games.join("Old Cave v1.1");
        fs::rename(&place, &moved).unwrap();
        w.apply();
        let folder = moved.join(program).parent().unwrap().to_path_buf();
        assert_eq!(w.starts("Old Cave"), in_steam(&moved.join(program), &folder, ""), "{program}");
        assert_eq!(w.named("Old Cave")[0].app_id, id);
        assert_eq!(w.plan().changes, vec![]);
    }
}

#[test]
fn a_folder_of_games_that_was_added_as_one_game_gives_no_second_shortcut() {
    let (mut w, single) = World::with_dosbox();
    fs::remove_dir_all(single).unwrap();
    let all = w.games.join("DOS");
    let one = w.dosbox("DOS/One");
    w.dosbox("DOS/Two");
    let id = added_by_0_6(&mut w, &all, &format!("One/{DOSBOX}"));
    let plan = w.plan();
    // Now that GOG says what each one is, they are two games. Only the second one is new.
    assert_eq!(plan.games.len(), 2, "{:#?}", plan.games);
    assert_eq!((plan.games[0].place.clone(), plan.games[0].status.clone()), (one, Status::InSteam(id)));
    assert!(matches!(&plan.changes[..], [Change::Add { exe, .. }] if exe.contains("DOS/Two")), "{:#?}", plan.changes);
    assert_eq!(plan.library.games[0], w.library.games[0]);
}

#[test]
fn a_shortcut_made_by_hand_stays_as_it_is_when_gog_would_start_it_otherwise() {
    let (mut w, place) = World::with_dosbox();
    let exe = format!("\"{}\"", place.join(DOSBOX).display());
    let entry = ForeignShortcut { app_id: 0x9999_0001, name: "Mine".into(), exe: exe.clone(), ..Default::default() };
    fs::write(w.fake.shortcuts(RECENT_USER), kit::shortcuts_file(&[entry])).unwrap();
    assert_eq!(w.plan().games[0].launch.line, "");
    w.options.take_over = TakeOver::All;
    w.apply();
    assert_eq!(w.starts("Mine"), (exe, String::new(), String::new()));
    assert_eq!(w.plan().changes, vec![]);
}
