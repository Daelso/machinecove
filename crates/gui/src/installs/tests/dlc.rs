//! What a game's page says about its DLC, and what follows from the ticks.

use super::*;
use machinecove_engine::offer::Unusable;

fn dlc(id: &str, name: &str) -> FakeSetup {
    FakeSetup::gog(id, name).addon_of("1").file(&format!("dlc/{id}"), id.as_bytes())
}

impl Bench {
    fn named(&self, stem: &str, fake: &FakeSetup) -> Setup {
        read(&fake.write(self.dir.path(), stem).unwrap(), Duration::ZERO, &Memory::default()).unwrap()
    }

    /// The view with the game and these DLC. Each has its number in the name of its file.
    fn with_dlc(&self, game: &FakeSetup, all: &[FakeSetup]) -> View {
        let addons = all.iter().enumerate().map(|(at, fake)| self.named(&format!("setup_dlc{at}"), fake)).collect();
        self.offering(Offer::Ready { setup: self.setup(game), addons, unusable: vec![], coming: vec![] })
    }

    /// The page with the ticks, once everything is looked at.
    fn ticks(&self, view: &mut View) -> Sheet {
        self.looked(view);
        show(InstallsPage::Dlc(self.key()), view)
    }

    /// Chooses the row at this place on the page with the ticks.
    #[track_caller]
    fn tick(&self, view: &mut View, at: usize) {
        let sheet = self.ticks(view);
        let Act::Installs(Do::Pick(installer, pick)) = &sheet.rows[at].act else { panic!("{:#?}", sheet.rows[at]) };
        view.installers.pick(installer, pick.clone());
    }
}

fn chosen(sheet: &Sheet) -> Vec<bool> {
    sheet.rows.iter().filter_map(|row| if let Mark::Switch(on) = row.mark { Some(on) } else { None }).collect()
}

fn ids(order: &Order) -> Vec<&str> {
    order.setups.iter().map(|setup| setup.id.as_str()).collect()
}

/// The row on the game's page that leads to the ticks.
#[track_caller]
fn dlc_row(sheet: &Sheet) -> (&str, &str) {
    let row = sheet.rows.iter().find(|row| row.label.starts_with("DLC")).unwrap_or_else(|| panic!("{sheet:#?}"));
    assert!(matches!(&row.act, Act::Open(Page::Installs(InstallsPage::Dlc(_)))), "{row:?}");
    (&row.label, &row.detail)
}

/// What the row says, and what the page behind it says in full.
#[track_caller]
fn why_not(row: &Row) -> (&str, &str) {
    let Act::Open(Page::Note { text, .. }) = &row.act else { panic!("{row:#?}") };
    assert_eq!(row.mark, Mark::Switch(false));
    (row.detail.strip_prefix("Cannot go in. ").unwrap_or_else(|| panic!("{row:?}")), text)
}

#[test]
fn a_dlc_for_the_same_build_goes_along_and_others_wait_for_a_yes() {
    let bench = Bench::new();
    let all = [
        dlc("2", "Dark Cave: Bats"),
        dlc("3", "Dark Cave - The Lake").version("0.9").build_id("5"),
        dlc("4", "Dark Caverns").build_id("6"),
        dlc("5", "No Build").build_id(""),
    ];
    let mut view = bench.with_dlc(&cave(), &all);
    let s = bench.looked(&mut view);
    assert_eq!(labels(&s), [FOLDER, "DLC: 1 of 4", DELETE, "Install"]);
    assert_eq!(dlc_row(&s).1, "Without The Lake, Dark Caverns and 1 more");
    assert_eq!(ids(order(&s)), ["1", "2"]);
    assert!(!s.text.contains("not installed with it"), "{}", s.text);

    let page = bench.ticks(&mut view);
    assert_eq!(labels(&page), ["Bats", "The Lake", "Dark Caverns", "No Build", "Back"]);
    assert_eq!(chosen(&page), [true, false, false, false]);
    let details: Vec<&str> = page.rows.iter().map(|row| row.detail.as_str()).collect();
    assert_eq!(
        details[1..4],
        [
            "Off. For version 0.9, the game is 1.0",
            "Off. For another build of version 1.0",
            "Off. It may be for another build than 1.0"
        ]
    );
    for at in [1, 2, 3] {
        bench.tick(&mut view, at);
    }
    let s = bench.looked(&mut view);
    assert_eq!((dlc_row(&s), ids(order(&s))), (("DLC: 4 of 4", "All of them go in"), vec!["1", "2", "3", "4", "5"]));
    // The user can see afterwards that they do not match.
    assert_eq!(bench.ticks(&mut view).rows[1].detail, "For version 0.9, the game is 1.0");
    for at in 0..4 {
        bench.tick(&mut view, at);
    }
    let s = bench.looked(&mut view);
    assert_eq!((dlc_row(&s), ids(order(&s))), (("DLC: 0 of 4", "None of them goes in"), vec!["1"]));
}

#[test]
fn nothing_can_be_installed_before_the_dlc_were_looked_at() {
    let bench = Bench::new();
    let mut view = bench.with_dlc(&cave(), &[dlc("2", "Bats")]);
    let page = Page::Installs(InstallsPage::Offer(bench.key()));
    let before = bench.show(&view);
    assert_eq!((labels(&before), dlc_row(&before).1), (vec![FOLDER, "DLC", DELETE, "Install"], "Looking at them"));
    assert_eq!(waiting(&before), "Looking at the folder");
    let asks = wants(&page, &mut view);
    assert!(matches!(&asks[..], [InstallsAsk::Fits(_)]), "how much space it needs is not known yet: {asks:?}");
    assert!(wants(&page, &mut view).is_empty(), "still on its way");
    let ticks = show(InstallsPage::Dlc(bench.key()), &view);
    assert!(ticks.rows.iter().all(|row| matches!(row.act, Act::Back | Act::Nothing)), "{ticks:#?}");
    view.installers = InstallsView::default();
    assert_eq!(labels(&bench.looked(&mut view)), [FOLDER, "DLC: 1 of 1", DELETE, "Install"]);
    // It is asked once. The answer cannot change.
    view.installers.look_again();
    assert!(wants(&page, &mut view).iter().all(|ask| matches!(ask, InstallsAsk::Outlook(_))));
    // Another DLC arrives. That it stays out is no reason to go on before it was looked at.
    let lake = bench.named("setup_lake", &dlc("3", "Lake").build_id("5"));
    let Some(Offer::Ready { addons, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
    addons.push(lake);
    assert_eq!(waiting(&bench.show(&view)), "Looking at the folder");
    assert_eq!(labels(&bench.looked(&mut view)), [FOLDER, "DLC: 1 of 2", DELETE, "Install"]);
}

#[test]
fn ticks_belong_to_the_installer_and_to_the_files_of_the_dlc() {
    let bench = Bench::new();
    let (bats, lake) = (dlc("2", "Bats"), dlc("3", "Lake").build_id("5"));
    let mut view = bench.with_dlc(&cave(), &[bats.clone(), lake.clone()]);
    bench.tick(&mut view, 0);
    bench.tick(&mut view, 1);
    let going = |view: &mut View| ids(order(&bench.looked(view))).into_iter().map(String::from).collect::<Vec<_>>();
    assert_eq!(going(&mut view), ["1", "3"]);
    // The same files, found again.
    let again = bench.entry(view.entries[0].offer.as_deref().unwrap().clone());
    view.entries = vec![again];
    view.installers.look_again();
    view.installers.refresh(&Page::Installs(InstallsPage::Offer(bench.key())));
    assert_eq!(going(&mut view), ["1", "3"]);

    // Another file has the name of the first one. The tick of the second one stays.
    let replaced = |view: &mut View, stem: &str, fake: &FakeSetup| {
        let exe = fake.write(bench.dir.path(), stem).unwrap();
        File::options().write(true).open(&exe).unwrap().set_modified(SystemTime::UNIX_EPOCH).unwrap();
        let new = bench_read(&exe);
        let Some(Offer::Ready { addons, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
        let old = addons.iter_mut().find(|addon| addon.exe == exe).unwrap();
        assert_ne!(old.stamp, new.stamp);
        *old = new;
    };
    replaced(&mut view, "setup_dlc0", &bats);
    assert_eq!(going(&mut view), ["1", "2", "3"]);
    replaced(&mut view, "setup_dlc1", &lake);
    assert_eq!(going(&mut view), ["1", "2"]);

    // Another version of the game has ticks of its own.
    bench.tick(&mut view, 1);
    assert_eq!(going(&mut view), ["1", "2", "3"]);
    let Some(Offer::Ready { setup, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
    *setup = bench.named("setup_new", &cave().version("2.0").build_id("5"));
    let s = bench.looked(&mut view);
    assert_eq!(ids(order(&s)), ["1", "3"]);
}

fn bench_read(exe: &Path) -> Setup {
    read(exe, Duration::ZERO, &Memory::default()).unwrap()
}

#[test]
fn a_dlc_that_cannot_go_in_says_why_and_the_game_can_be_installed() {
    let bench = Bench::new();
    let bad = dlc("2", "Bad").file("PLAY.exe", b"other");
    let mut view = bench.with_dlc(&cave(), &[bad, dlc("3", "Good")]);
    let refusal = Refusal::Unreadable("it has a condition that MachineCove does not know: New('x')".into());
    let odd = Unusable { exe: "/games/odd.exe".into(), title: "Dark Cave: Odd".into(), refusal };
    let Some(Offer::Ready { unusable, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
    unusable.push(odd);
    let s = bench.looked(&mut view);
    assert_eq!((dlc_row(&s), ids(order(&s))), (("DLC: 1 of 3", "Without Bad and Odd"), vec!["1", "3"]));
    let page = bench.ticks(&mut view);
    let replace = "It would replace \"PLAY.exe\" of the game with another file.";
    assert_eq!(why_not(&page.rows[0]), (replace, replace));
    let (short, whole) = why_not(&page.rows[2]);
    assert!(short.starts_with("MachineCove cannot read this installer") && whole.ends_with("New('x')."), "{whole}");

    // Also if it is all that there is.
    let Some(Offer::Ready { addons, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
    addons.clear();
    let s = bench.looked(&mut view);
    assert_eq!((dlc_row(&s).0, ids(order(&s))), ("DLC: 0 of 1", vec!["1"]));
}

#[test]
fn what_can_go_in_follows_the_language() {
    let bench = Bench::new();
    let only_german = FakeSetup::gog("2", "Voices").addon_of("1").info("").version("1.0.[123456]").file_when(
        "dlc/de",
        b"d",
        &When::gog("de-DE#", ""),
    );
    let mut view = bench.with_dlc(&in_languages(), &[only_german]);
    let s = bench.looked(&mut view);
    assert_eq!((order(&s).wants.language.as_str(), dlc_row(&s).0), ("en-US", "DLC: 0 of 1"));
    let page = bench.ticks(&mut view);
    let (short, whole) = why_not(&page.rows[0]);
    assert_eq!(short, "It has no files for English.");
    assert_eq!(whole, "It has no files for English. You can choose another language on the page of the game.");
    let languages = show(InstallsPage::Language(bench.key()), &view);
    assert_eq!(
        (row_of(&languages, "German").detail.as_str(), row_of(&languages, "Polish").detail.as_str()),
        ("", "Without Voices")
    );
    choose(&mut view, &languages, "German");
    let s = bench.looked(&mut view);
    assert_eq!((order(&s).wants.language.as_str(), ids(order(&s))), ("de-DE", vec!["1", "2"]));
}

/// The game is the same in every language, but a DLC is not.
#[test]
fn a_language_is_asked_for_if_a_ticked_dlc_needs_one() {
    let bench = Bench::new();
    // Without its notes, which would only be for English.
    let game = FakeSetup::gog("1", "Dark Cave").info("");
    let game = game.file_when("play.exe", b"play", &When::gog("en-US#de-DE#", ""));
    let voices = dlc("2", "Voices").file_when("en", b"e", &When::gog("en-US#", "")).file_when(
        "de",
        b"dd",
        &When::gog("de-DE#", ""),
    );
    let bats = FakeSetup::gog("3", "Bats").addon_of("1").info("");
    let bats = bats.file_when("bats", b"b", &When::gog("en-US#de-DE#", ""));
    let mut view = bench.with_dlc(&game, &[voices, bats]);
    assert_eq!(labels(&bench.looked(&mut view)), [FOLDER, "Language", "DLC: 2 of 2", DELETE, "Install"]);
    let page = show(InstallsPage::Language(bench.key()), &view);
    assert_eq!(labels(&page), ["English", "German"]);
    bench.tick(&mut view, 0);
    assert_eq!(labels(&bench.looked(&mut view)), [FOLDER, "DLC: 1 of 2", DELETE, "Install"]);
    assert_eq!(sheet(&InstallsPage::Language(bench.key()), &view), None);

    // A game that names no language leaves the choice to the DLC.
    let game = FakeSetup::gog("1", "Dark Cave").info("").file_when("play.exe", b"play", &When::default());
    let voices = FakeSetup::gog("2", "Voices").addon_of("1").file_when("en", b"e", &When::gog("en-US#", "")).file_when(
        "de",
        b"dd",
        &When::gog("de-DE#", ""),
    );
    let mut view = bench.with_dlc(&game, &[voices]);
    view.language = Some("german".into());
    assert_eq!(order(&bench.looked(&mut view)).wants.language, "de-DE");
}

#[test]
fn of_the_same_dlc_only_one_goes_in() {
    let bench = Bench::new();
    let old = || dlc("2", "Bats").version("0.9").build_id("5");
    // The one for this build is ticked, wherever it stands. Of two equal ones it is the first.
    let mut view = bench.with_dlc(&cave(), &[old(), dlc("2", "Bats"), dlc("2", "Bats")]);
    let s = bench.looked(&mut view);
    assert_eq!(
        (dlc_row(&s).0, order(&s).setups[1].exe.file_name().unwrap()),
        ("DLC: 1 of 3", "setup_dlc1.exe".as_ref())
    );
    let page = bench.ticks(&mut view);
    assert_eq!(chosen(&page), [false, true, false]);
    for at in [0, 2] {
        let (short, whole) = why_not(&page.rows[at]);
        assert_eq!(short, "The same DLC is ticked already.");
        assert!(
            whole.contains("setup_dlc1.exe") && whole.contains("version 1.0") && whole.contains("Untick"),
            "{whole}"
        );
    }
    bench.tick(&mut view, 1);
    assert_eq!(chosen(&bench.ticks(&mut view)), [false, false, true], "the other one for this build");
    bench.tick(&mut view, 2);
    bench.tick(&mut view, 0);
    let page = bench.ticks(&mut view);
    assert_eq!(chosen(&page), [true, false, false]);
    assert_eq!(why_not(&page.rows[1]).0, "The same DLC is ticked already.");
}

#[test]
fn dlc_that_do_not_fit_together_name_each_other() {
    let bench = Bench::new();
    let all = [dlc("2", "Dark Cave: Bats").file("a", b"one"), dlc("3", "Lake").file("a", b"two"), dlc("4", "Trees")];
    let mut view = bench.with_dlc(&cave(), &all);
    let page = bench.ticks(&mut view);
    assert_eq!(chosen(&page), [true, false, true]);
    let (short, whole) = why_not(&page.rows[1]);
    assert_eq!(short, "It does not go together with Bats.");
    assert!(whole.contains("\"a\"") && whole.contains("Untick Bats"), "{whole}");
    bench.tick(&mut view, 0);
    assert_eq!(ids(order(&bench.looked(&mut view))), ["1", "3", "4"]);
    assert_eq!(why_not(&bench.ticks(&mut view).rows[0]).0, "It does not go together with Lake.");
}

#[test]
fn sizes_and_warnings_follow_the_ticks() {
    let bench = Bench::new();
    let physx = dlc("2", "Bats").dependency("__redist/PhysX/x.exe", b"x").dependency("__redist/MSVC2015/vc.exe", b"x");
    let mut view = bench.with_dlc(&cave(), &[physx, dlc("3", "Lake")]);
    view.settings.delete_installers = true;
    let sizes: Vec<u64> = view.entries[0].offer.as_ref().unwrap().addons().iter().map(|a| a.installer_bytes).collect();
    let own = view.entries[0].offer.as_ref().unwrap().setup().unwrap().installer_bytes;
    let frees = |bytes: u64| format!("Frees {}", size_in_words(bytes));

    let s = bench.looked(&mut view);
    assert!(s.text.contains("It takes 9.6 GB"), "{}", s.text);
    let warning = "This game may not start:\nBats: PhysX is not installed with it";
    assert!(s.text.contains(warning) && s.text.contains("Uses Visual C++, which Proton brings."), "{}", s.text);
    let row = row_of(&s, DELETE);
    let detail = format!("Off: the game may not start. {}", frees(own + sizes[0] + sizes[1]));
    assert_eq!((row.mark.on(), row.detail.as_str()), (Some(false), detail.as_str()));
    // The page with the ticks says it too.
    let page = bench.ticks(&mut view);
    assert!(page.text.contains("Together they take 9.6 GB") && page.text.contains("700 GB are free"), "{}", page.text);

    bench.tick(&mut view, 0);
    let s = bench.looked(&mut view);
    assert!(s.text.contains("It takes 6.4 GB") && !s.text.contains("may not start"), "{}", s.text);
    assert!(!s.text.contains("Visual C++"), "{}", s.text);
    let row = row_of(&s, DELETE);
    assert_eq!((row.mark.on(), row.detail.as_str()), (Some(true), frees(own + sizes[1]).as_str()));

    // What the user turned on stays on, but the warning is there.
    choose(&mut view, &s, DELETE);
    let s = bench.show(&view);
    choose(&mut view, &s, DELETE);
    bench.tick(&mut view, 0);
    let s = bench.looked(&mut view);
    assert!(order(&s).delete_installers && s.text.contains(warning), "{}", s.text);
}

/// Once the game is installed, it is too late for them.
#[test]
fn installers_that_are_not_ready_are_named_because_they_could_be_dlc() {
    let bench = Bench::new();
    let mut view = bench.with_dlc(&cave(), &[dlc("2", "Bats")]);
    let waits_for = |view: &mut View, all: &[&str]| {
        let Some(Offer::Ready { coming, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
        *coming = all.iter().map(ToString::to_string).collect();
        bench.looked(view)
    };
    let s = waits_for(&mut view, &[]);
    assert!(!s.text.contains("Not ready yet") && dlc_row(&s).1 == "All of them go in", "{}", s.text);
    let s = waits_for(&mut view, &["Dark Cave: Lake"]);
    let words = "\nNot ready yet: Lake\nIf this is DLC for the game, wait for it. DLC cannot be added later yet.\n";
    assert!(s.text.contains(words), "{}", s.text);
    assert_eq!((dlc_row(&s).1, ids(order(&s))), ("All that are ready go in", vec!["1", "2"]));
    let s = waits_for(&mut view, &["Lake", "Trees", "Fog"]);
    assert!(
        s.text.contains("Not ready yet: Lake, Trees and 1 more\nIf one of them is DLC for the game, wait"),
        "{}",
        s.text
    );
    // One empty line is enough below a warning.
    let mut view = bench.with_dlc(&cave().dependency("__redist/PhysX/x.exe", b"x"), &[]);
    let s = waits_for(&mut view, &["Lake"]);
    assert!(s.text.contains("\n\nNot ready yet: Lake") && !s.text.contains("\n\n\n"), "{}", s.text);
    // Also without any DLC so far.
    let mut view = bench.view(&cave());
    let s = waits_for(&mut view, &["Lake"]);
    assert!(s.text.contains("Not ready yet: Lake") && order(&s).setups.len() == 1, "{}", s.text);
}

/// "Delete the installer" was said about the files that were there then.
#[test]
fn a_choice_about_deleting_does_not_reach_a_dlc_that_comes_later() {
    let bench = Bench::new();
    let arrives = |view: &mut View, stem: &str, fake: &FakeSetup| {
        let new = bench.named(stem, fake);
        let Some(Offer::Ready { addons, .. }) = view.entries[0].offer.as_deref_mut() else { panic!() };
        addons.push(new);
    };
    let deletes = |view: &mut View| {
        let s = bench.looked(view);
        assert_eq!(row_of(&s, DELETE).mark.on(), Some(order(&s).delete_installers));
        order(&s).delete_installers
    };
    for usual in [false, true] {
        let mut view = bench.with_dlc(&cave(), &[dlc("2", "Bats")]);
        view.settings.delete_installers = usual;
        let s = bench.looked(&mut view);
        choose(&mut view, &s, DELETE);
        assert_eq!(deletes(&mut view), !usual);
        // One that stays out changes nothing. If the user ticks it, that is a choice too.
        arrives(&mut view, "setup_other", &dlc("3", "Lake").build_id("5"));
        assert_eq!(deletes(&mut view), !usual);
        bench.tick(&mut view, 1);
        assert_eq!(deletes(&mut view), !usual);
        bench.tick(&mut view, 0);
        assert_eq!(deletes(&mut view), !usual, "less goes in");
        // One that is ticked by itself.
        arrives(&mut view, "setup_later", &dlc("4", "Trees"));
        assert!(!deletes(&mut view), "a yes was not about this one, and a no stays a no");
        let s = bench.looked(&mut view);
        choose(&mut view, &s, DELETE);
        assert!(deletes(&mut view), "now it is about this one too");
    }
    // The usual start value has its reasons.
    let mut view = bench.view(&cave());
    view.settings.delete_installers = true;
    for _ in 0..2 {
        let s = bench.looked(&mut view);
        choose(&mut view, &s, DELETE);
    }
    arrives(&mut view, "setup_physx", &dlc("5", "Fog").dependency("__redist/PhysX/x.exe", b"x"));
    assert!(!deletes(&mut view));
    assert!(row_of(&bench.show(&view), DELETE).detail.starts_with("Off: the game may not start."));
}

#[test]
fn a_drive_that_is_too_full_for_all_may_have_room_for_less() {
    let bench = Bench::new();
    let mut view = bench.with_dlc(&cave(), &[dlc("2", "Bats"), dlc("3", "Lake")]);
    let page = Page::Installs(InstallsPage::Dlc(bench.key()));
    let look = |view: &mut View| while answer(view, &page, |_| Ok(9_000_000_000)) > 0 {};
    look(&mut view);
    assert_eq!(waiting(&bench.show(&view)), "Not enough space");
    let text = show(InstallsPage::Dlc(bench.key()), &view).text;
    assert!(text.contains("this needs 13 GB, and 9.0 GB are free"), "{text}");
    let Act::Installs(Do::Pick(installer, pick)) = show(InstallsPage::Dlc(bench.key()), &view).rows[0].act.clone()
    else {
        panic!()
    };
    view.installers.pick(&installer, pick);
    look(&mut view);
    assert_eq!(ids(order(&bench.show(&view))), ["1", "3"]);
}

#[test]
fn the_end_page_names_the_dlc_that_went_in() {
    let bench = Bench::new();
    let mut view =
        bench.with_dlc(&cave(), &[dlc("2", "Dark Cave: Bats"), dlc("3", "Lake"), dlc("4", "Trees").build_id("5")]);
    let order = order(&bench.looked(&mut view)).clone();
    let end = |order: &Order| show(InstallsPage::Done(Finished::new(done(Some("play.exe")), order)), &view).text;
    let text = end(&order);
    assert!(text.contains("Installed with it: Bats, Lake.") && !text.contains("Trees"), "{text}");
    let sum = order.setups.iter().map(|setup| setup.installer_bytes).sum();
    assert!(text.contains(&format!("takes {}", size_in_words(sum))), "{text}");
    let alone = Order { setups: order.setups[..1].to_vec(), ..order };
    assert!(!end(&alone).contains("Installed with it"));
}

#[test]
fn thirty_dlc_do_not_bury_the_button() {
    let bench = Bench::new();
    let name = |n: usize| format!("Dark Cave: The Extraordinarily Long And Winding Chronicle Of Number {n}");
    let all: Vec<FakeSetup> =
        (2..32).map(|n| dlc(&n.to_string(), &name(n)).dependency(&format!("__redist/Part{n}/x.exe"), b"x")).collect();
    let mut view = bench.with_dlc(&cave(), &all);
    let s = bench.looked(&mut view);
    assert_eq!(labels(&s), [FOLDER, "DLC: 30 of 30", DELETE, "Install"]);
    assert_eq!(order(&s).setups.len(), 31);
    assert!(s.text.contains("and 27 more") && s.text.lines().count() < 14, "{}", s.text);
    let page = bench.ticks(&mut view);
    assert_eq!((page.rows.len(), &page.rows[30].act), (31, &Act::Back));
    assert!(page.text.chars().count() < 300, "{}", page.text);
    let end = Finished::new(done(Some("play.exe")), order(&s));
    let text = show(InstallsPage::Done(end), &view).text;
    let lines: usize = text.lines().map(|line| line.chars().count() / 44 + 1).sum();
    assert!(text.contains("and 25 more") && lines <= 14, "{lines} lines: {text}");
}
