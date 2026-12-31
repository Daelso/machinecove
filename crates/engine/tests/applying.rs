#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_engine::album::Album;
use machinecove_engine::apply::{Job, Program, Restart, add_program, apply, undo, whole_files};
use machinecove_engine::art::Look;
use machinecove_engine::backup;
use machinecove_engine::control::{Mode, State, SteamControl};
use machinecove_engine::cove::Cove;
use machinecove_engine::library::Library;
use machinecove_engine::live::Shown;
use machinecove_engine::plan::Options;
use machinecove_engine::scan::{ScanOptions, ScanResult, scan};
use machinecove_engine::steam::Steam;
use machinecove_engine::web::{Download, Lookups};
use machinecove_engine::{Error, Result};
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, RECENT_USER, write};
use std::cell::{Cell, RefCell};
use std::fs;
use std::path::PathBuf;
use std::time::Duration;

/// A pretend Steam that can be told to misbehave.
struct Pretend {
    mode: Mode,
    running: Cell<bool>,
    game: bool,
    closes: bool,
    /// Whether it shows pictures without a new start.
    listens: bool,
    /// Runs while Steam closes, because that is when the real one rewrites its files.
    on_close: RefCell<Option<Box<dyn FnOnce()>>>,
    log: RefCell<Vec<&'static str>>,
}

impl Pretend {
    fn new() -> Self {
        Self {
            mode: Mode::Desktop,
            running: Cell::new(true),
            game: false,
            closes: true,
            listens: true,
            on_close: RefCell::new(None),
            log: RefCell::new(Vec::new()),
        }
    }
}

impl SteamControl for Pretend {
    fn show(&self, pictures: &[Shown]) -> Result<()> {
        assert!(pictures.iter().all(|p| p.file.is_file()));
        self.log.borrow_mut().push("show");
        if self.listens { Ok(()) } else { Err(Error::new("closed")) }
    }
    fn state(&self) -> Result<State> {
        Ok(State { mode: self.mode, steam_running: self.running.get(), game_running: self.game })
    }
    fn ask_to_close(&self) -> Result<()> {
        self.log.borrow_mut().push("close");
        if self.closes {
            if let Some(f) = self.on_close.borrow_mut().take() {
                f();
            }
            self.running.set(false);
        }
        Ok(())
    }
    fn start(&self) -> Result<()> {
        self.log.borrow_mut().push("start");
        self.running.set(true);
        Ok(())
    }
    fn wait(&self, _: Duration) {}
}

struct World {
    dir: tempfile::TempDir,
    fake: FakeSteam,
    steam: Steam,
    scans: Vec<ScanResult>,
    library: PathBuf,
    backups: PathBuf,
    options: Options,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        kit::ffrs(&dir.path().join("Games")).unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let steam = Steam::open(&fake.root).unwrap();
        let data = dir.path().join("data");
        let mut w = Self {
            fake,
            steam,
            scans: vec![],
            library: data.join("library.json"),
            backups: data.join("backups"),
            options: Options::default(),
            dir,
        };
        w.rescan();
        w
    }

    fn rescan(&mut self) {
        self.scans =
            scan(&[self.dir.path().join("Games")], &ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() });
    }

    fn job(&self) -> Job<'_> {
        Job {
            steam: &self.steam,
            user: RECENT_USER,
            library: &self.library,
            backups: &self.backups,
            scans: &self.scans,
            options: &self.options,
        }
    }

    fn apply(&self, control: &Pretend) -> Result<machinecove_engine::apply::Outcome> {
        let plan = self.job().preview()?;
        apply(&self.job(), &plan, control, &mut |_| {})
    }

    fn files(&self) -> (Vec<u8>, Vec<u8>, Option<Vec<u8>>) {
        (
            fs::read(self.fake.shortcuts(RECENT_USER)).unwrap(),
            fs::read(self.fake.config()).unwrap(),
            fs::read(&self.library).ok(),
        )
    }
}

fn message(r: Result<machinecove_engine::apply::Outcome>) -> String {
    match r {
        Ok(_) => panic!("should have been refused"),
        Err(Error(m)) => m,
    }
}

#[test]
fn apply_closes_steam_writes_what_was_shown_and_starts_it_again() {
    let w = World::new();
    let plan = w.job().preview().unwrap();
    let steam = Pretend::new();
    let done = apply(&w.job(), &plan, &steam, &mut |_| {}).unwrap();
    assert_eq!(*steam.log.borrow(), vec!["close", "start"]);
    assert_eq!(done.restart, Restart::Started);
    let (shortcuts, config, library) = w.files();
    assert_eq!(shortcuts, plan.shortcuts.after);
    assert_eq!(config, plan.config.after);
    assert_eq!(Library::load(&w.library).unwrap(), plan.library);
    assert!(library.is_some());
    assert_eq!(w.job().preview().unwrap().changes, vec![]);
}

#[test]
fn steam_that_was_not_running_stays_closed() {
    let w = World::new();
    let steam = Pretend::new();
    steam.running.set(false);
    assert_eq!(w.apply(&steam).unwrap().restart, Restart::WasNotRunning);
    assert!(steam.log.borrow().is_empty());
}

#[test]
fn gaming_mode_a_running_game_and_a_missing_proton_refuse_before_closing_steam() {
    let mut w = World::new();
    let before = w.files();
    let gaming = Pretend { mode: Mode::Gaming, ..Pretend::new() };
    assert!(message(w.apply(&gaming)).contains("Desktop Mode"));
    let playing = Pretend { game: true, ..Pretend::new() };
    assert!(message(w.apply(&playing)).contains("game is running"));
    w.options.tool = "proton_9".into();
    let steam = Pretend::new();
    assert!(message(w.apply(&steam)).contains("not installed"));
    for s in [&gaming, &playing, &steam] {
        assert!(s.log.borrow().is_empty());
    }
    assert_eq!(w.files(), before);
}

#[test]
fn steam_that_will_not_close_means_nothing_is_written() {
    let w = World::new();
    let before = w.files();
    let stuck = Pretend { closes: false, ..Pretend::new() };
    assert!(message(w.apply(&stuck)).contains("did not close"));
    assert_eq!(w.files(), before);
    assert!(!w.backups.exists());
}

#[test]
fn what_steam_saves_while_closing_is_kept() {
    let w = World::new();
    let steam = Pretend::new();
    let path = w.fake.shortcuts(RECENT_USER);
    let mut entries = kit::awkward_shortcuts();
    entries[0].last_play_time = 1_800_000_000;
    let newer = kit::shortcuts_file(&entries);
    let written = newer.clone();
    *steam.on_close.borrow_mut() = Some(Box::new(move || fs::write(path, written).unwrap()));
    w.apply(&steam).unwrap();
    let now = w.files().0;
    assert_eq!(now[..newer.len() - 2], newer[..newer.len() - 2]);
}

#[test]
fn a_different_plan_after_closing_is_not_written_unseen() {
    let w = World::new();
    let steam = Pretend::new();
    let path = w.fake.shortcuts(RECENT_USER);
    let exe = w.dir.path().join("Games/FINAL FANTASY RESONANCE/FFRS.exe");
    let mut entries = kit::awkward_shortcuts();
    entries.push(kit::ForeignShortcut {
        app_id: 9,
        name: "x".into(),
        exe: format!("\"{}\"", exe.display()),
        ..Default::default()
    });
    let theirs = kit::shortcuts_file(&entries);
    let copy = theirs.clone();
    *steam.on_close.borrow_mut() = Some(Box::new(move || fs::write(path, copy).unwrap()));
    assert!(message(w.apply(&steam)).contains("run it again"));
    assert_eq!(w.files().0, theirs);
    assert_eq!(*steam.log.borrow(), vec!["close", "start"], "Steam must come back after a refusal");
}

#[test]
fn a_file_damaged_while_closing_stops_the_write_and_steam_comes_back() {
    let w = World::new();
    let steam = Pretend::new();
    let path = w.fake.config();
    *steam.on_close.borrow_mut() = Some(Box::new(move || fs::write(path, "\"broken").unwrap()));
    let shortcuts = w.files().0;
    w.apply(&steam).map(|_| ()).unwrap_err();
    assert_eq!(w.files().0, shortcuts);
    assert_eq!(*steam.log.borrow(), vec!["close", "start"]);
}

#[test]
fn a_failed_write_puts_everything_back() {
    let w = World::new();
    let before = w.files();
    // The library is written last. A folder in its place makes that step fail.
    let plan = w.job().preview().unwrap();
    let steam = Pretend::new();
    let blocked = w.library.clone();
    *steam.on_close.borrow_mut() = Some(Box::new(move || {
        fs::create_dir_all(blocked.parent().unwrap().join(".library.json.machinecove-new/x")).unwrap();
    }));
    let e = apply(&w.job(), &plan, &steam, &mut |_| {}).map(|_| ()).unwrap_err();
    assert!(e.0.contains("put back"), "{e}");
    assert_eq!(w.files(), before);
    assert_eq!(*steam.log.borrow(), vec!["close", "start"]);
}

#[test]
fn undo_restores_the_exact_files() {
    let w = World::new();
    let before = w.files();
    w.apply(&Pretend::new()).unwrap();
    undo(&w.steam, &w.library, &w.backups, &Pretend::new(), &mut |_| {}).unwrap();
    assert_eq!(w.files().0, before.0);
    assert_eq!(w.files().1, before.1);
    assert!(Library::load(&w.library).unwrap().games.is_empty());
    // Nothing is left to undo, and the game can be added again.
    assert!(undo(&w.steam, &w.library, &w.backups, &Pretend::new(), &mut |_| {}).is_err());
    assert_eq!(w.job().preview().unwrap().changes.len(), 1);
}

#[test]
fn undo_goes_back_one_apply_at_a_time() {
    let mut w = World::new();
    w.apply(&Pretend::new()).unwrap();
    let first = w.files();
    write(w.dir.path().join("Games/Moon Quest/play.exe"), FakeExe::gui().product("Moon Quest").build()).unwrap();
    w.rescan();
    w.apply(&Pretend::new()).unwrap();
    undo(&w.steam, &w.library, &w.backups, &Pretend::new(), &mut |_| {}).unwrap();
    assert_eq!(w.files(), first);
    undo(&w.steam, &w.library, &w.backups, &Pretend::new(), &mut |_| {}).unwrap();
    assert!(Library::load(&w.library).unwrap().games.is_empty());
}

#[test]
fn whole_files_can_be_restored_from_a_backup() {
    let w = World::new();
    let before = w.files();
    w.apply(&Pretend::new()).unwrap();
    fs::write(w.fake.shortcuts(RECENT_USER), "ruined by something else").unwrap();
    let id = backup::list(&w.backups).unwrap()[0].id.clone();
    whole_files(&w.steam, &w.library, &w.backups, &id, &Pretend::new(), &mut |_| {}).unwrap();
    assert_eq!(w.files().0, before.0);
    assert_eq!(w.files().1, before.1);
    assert_eq!(backup::list(&w.backups).unwrap().len(), 2, "the ruined files are backed up too");
}

#[cfg(unix)]
#[test]
fn backups_are_private_and_file_permissions_are_kept() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |p: &std::path::Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    let w = World::new();
    fs::set_permissions(w.fake.config(), fs::Permissions::from_mode(0o755)).unwrap();
    w.apply(&Pretend::new()).unwrap();
    assert_eq!(mode(&w.fake.config()), 0o755);
    let folder = w.backups.join(&backup::list(&w.backups).unwrap()[0].id);
    assert_eq!(mode(&folder), 0o700);
    for file in fs::read_dir(folder).unwrap() {
        assert_eq!(mode(&file.unwrap().path()), 0o600);
    }
}

#[cfg(unix)]
#[test]
fn a_restored_config_that_was_missing_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let w = World::new();
    w.apply(&Pretend::new()).unwrap();
    fs::remove_file(w.fake.config()).unwrap();
    whole_files(&w.steam, &w.library, &w.backups, "1", &Pretend::new(), &mut |_| {}).unwrap();
    assert_eq!(fs::metadata(w.fake.config()).unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_linux_program_can_be_added_once_without_proton_and_undone() {
    let w = World::new();
    let before = w.files();
    let exe = w.dir.path().join("cove");
    fs::write(&exe, "x").unwrap();
    let add = |exe: &std::path::Path| {
        let program = Program { name: "Cove", exe, launch_options: "\"/my games\"" };
        let steam = Pretend::new();
        let done = add_program(&w.steam, RECENT_USER, &w.library, &w.backups, &program, &steam, &mut |_| {});
        (done, steam.log.borrow().clone())
    };
    let (done, log) = add(&exe);
    assert_eq!(done.unwrap().restart, Restart::Started);
    assert_eq!(log, vec!["close", "start"]);
    let list = machinecove_core::shortcuts::Shortcuts::parse(&w.files().0).unwrap().list();
    let new = list.last().unwrap();
    assert_eq!((new.name.as_str(), new.launch_options.as_str()), ("Cove", "\"/my games\""));
    assert_eq!(new.exe, format!("\"{}\"", exe.display()));
    assert_eq!(w.files().1, before.1, "a Linux program needs no Proton");

    let (again, log) = add(&exe);
    assert!(again.unwrap_err().0.contains("already in Steam"));
    assert!(log.is_empty(), "Steam must not close for nothing");
    assert!(add(&w.dir.path().join("no$(x)")).0.is_err());
    assert!(add(&w.dir.path().join("missing")).0.is_err());

    undo(&w.steam, &w.library, &w.backups, &Pretend::new(), &mut |_| {}).unwrap();
    assert_eq!(w.files().0, before.0);
}

#[test]
fn only_the_last_ten_backups_are_kept() {
    let mut w = World::new();
    for i in 0..12 {
        let name = format!("Quest {i}");
        write(w.dir.path().join(format!("Games/{name}/play.exe")), FakeExe::gui().product(&name).build()).unwrap();
        w.rescan();
        w.apply(&Pretend::new()).unwrap();
    }
    assert_eq!(backup::list(&w.backups).unwrap().len(), 10);
}

struct NoInternet;

impl Download for NoInternet {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        Err(Error::new("offline"))
    }
}

#[test]
fn a_game_gets_its_pictures_with_the_shortcut_and_loses_them_with_undo() {
    let w = World::new();
    let steam = Pretend::new();
    let album = Album::new(w.library.parent().unwrap(), &w.dir.path().join("cache"), &Lookups::new(true));
    let cove = Cove {
        steam: &w.steam,
        user: RECENT_USER,
        data: w.library.parent().unwrap(),
        album: &album,
        web: &NoInternet,
        control: &steam,
    };
    assert_eq!((cove.library(), cove.backups()), (w.library.clone(), w.backups.clone()));
    let grid = w.steam.shortcuts_path(RECENT_USER).with_file_name("grid");
    let count = || fs::read_dir(&grid).map_or(0, |d| d.count());
    let plan = cove.preview(&w.scans, &w.options).unwrap();
    let done = cove.apply(&w.scans, &w.options, &plan, &mut |_| {}).unwrap();
    assert!(done.outcome.is_some() && done.pictures >= 1);
    assert_eq!(count(), 4 * done.pictures, "cover, wide picture, banner and icon");

    // Only pictures are missing: Steam stays open.
    fs::remove_dir_all(&grid).unwrap();
    let plan = cove.preview(&w.scans, &w.options).unwrap();
    assert_eq!((plan.changes.len(), cove.wanting(&plan).len()), (0, done.pictures));
    steam.log.borrow_mut().clear();
    let again = cove.apply(&w.scans, &w.options, &plan, &mut |_| {}).unwrap();
    assert!(again.outcome.is_none() && again.pictures == done.pictures);
    assert_eq!(*steam.log.borrow(), ["show"]);

    cove.undo(&mut |_| {}).unwrap();
    assert_eq!(count(), 0);
}

#[test]
fn a_failed_apply_leaves_no_pictures_behind() {
    let w = World::new();
    let steam = Pretend { closes: false, ..Pretend::new() };
    let album = Album::new(w.library.parent().unwrap(), &w.dir.path().join("cache"), &Lookups::new(true));
    let data = w.library.parent().unwrap();
    let cove = Cove { steam: &w.steam, user: RECENT_USER, data, album: &album, web: &NoInternet, control: &steam };
    let plan = cove.preview(&w.scans, &w.options).unwrap();
    assert!(cove.apply(&w.scans, &w.options, &plan, &mut |_| {}).is_err());
    let grid = w.steam.shortcuts_path(RECENT_USER).with_file_name("grid");
    assert_eq!(fs::read_dir(&grid).map_or(0, |d| d.count()), 0);
}

#[test]
fn machinecove_can_put_itself_in_steam_with_its_own_pictures() {
    let w = World::new();
    let (steam, data) = (Pretend::new(), w.library.parent().unwrap());
    let album = Album::new(data, &w.dir.path().join("cache"), &Lookups::new(true));
    let cove = Cove { steam: &w.steam, user: RECENT_USER, data, album: &album, web: &NoInternet, control: &steam };
    let exe = w.dir.path().join("machinecove");
    fs::write(&exe, "x").unwrap();
    cove.add_self(&exe, &mut |_| {}).unwrap();
    let grid = w.steam.shortcuts_path(RECENT_USER).with_file_name("grid");
    let list = machinecove_core::shortcuts::Shortcuts::parse(&w.files().0).unwrap().list();
    let id = list.last().unwrap().app_id;
    for name in [
        format!("{id}p.png"),
        format!("{id}.png"),
        format!("{id}_hero.png"),
        format!("{id}_logo.png"),
        format!("{id}_icon.png"),
    ] {
        assert!(grid.join(&name).is_file(), "{name}");
    }
    assert!(cove.add_self(&exe, &mut |_| {}).is_err());
    assert!(grid.join(format!("{id}p.png")).is_file(), "a second try must not take the pictures away");
    assert_eq!(list.last().unwrap().icon, grid.join(format!("{id}_icon.png")).to_str().unwrap());
    cove.undo(&mut |_| {}).unwrap();
    assert_eq!(fs::read_dir(&grid).unwrap().count(), 0);
}

#[test]
fn a_running_steam_is_asked_to_show_missing_covers_at_once() {
    for (listens, running) in [(true, true), (false, true), (true, false)] {
        let w = World::new();
        let steam = Pretend { listens, ..Pretend::new() };
        let data = w.library.parent().unwrap();
        let album = Album::new(data, &w.dir.path().join("cache"), &Lookups::new(true));
        let cove = Cove { steam: &w.steam, user: RECENT_USER, data, album: &album, web: &NoInternet, control: &steam };
        let (scans, options) = (&w.scans, &w.options);
        let plan = cove.preview(scans, options).unwrap();
        cove.apply(scans, options, &plan, &mut |_| {}).unwrap();
        fs::remove_dir_all(w.steam.shortcuts_path(RECENT_USER).with_file_name("grid")).unwrap();
        steam.running.set(running);
        steam.log.borrow_mut().clear();
        let plan = cove.preview(scans, options).unwrap();
        let done = cove.apply(scans, options, &plan, &mut |_| {}).unwrap();
        assert!(done.outcome.is_none() && done.pictures > 0);
        assert_eq!(done.shown, listens && running);
        let asked: &[&str] = if running { &["show"] } else { &[] };
        assert_eq!(*steam.log.borrow(), asked, "Steam must not be closed for a cover");
    }
}

#[test]
fn a_new_cover_needs_no_restart_and_undo_takes_it_away() {
    use machinecove_engine::art::{Match, Pick};
    use machinecove_engine::cove::Dressed;
    for (listens, running) in [(true, true), (false, true), (true, false)] {
        let mut w = World::new();
        let steam = Pretend { listens, ..Pretend::new() };
        let data = w.library.parent().unwrap().to_path_buf();
        let album = Album::new(&data, &w.dir.path().join("cache"), &Lookups::new(true));
        let user = RECENT_USER;
        let cove = |w: &World, f: &dyn Fn(&Cove)| {
            f(&Cove { steam: &w.steam, user, data: &data, album: &album, web: &NoInternet, control: &steam });
        };
        let mut picture = std::io::Cursor::new(vec![]);
        image::RgbImage::from_pixel(20, 30, image::Rgb([0, 0, 200]))
            .write_to(&mut picture, image::ImageFormat::Png)
            .unwrap();
        let name = album.shelf().keep(picture.get_ref()).unwrap();
        let picked = album.shelf().read(&name).unwrap();
        let place = w.scans[0].games.iter().find(|g| g.exe.is_some()).unwrap().place.clone();
        w.options.choices.entry(place.clone()).or_default().look.cover = Some(Pick::Picked(name));
        let grid = w.steam.shortcuts_path(user).with_file_name("grid");
        let covers = || -> Vec<Vec<u8>> {
            let files = fs::read_dir(&grid).into_iter().flatten().flatten().map(|e| e.path());
            files
                .filter(|p| p.file_stem().unwrap().to_str().unwrap().ends_with('p'))
                .map(|p| fs::read(p).unwrap())
                .collect()
        };

        cove(&w, &|cove| {
            let plan = cove.preview(&w.scans, &w.options).unwrap();
            assert_eq!(cove.dress(&plan, &place).unwrap(), Dressed::NotYet);
            assert!(covers().is_empty(), "a game that is not in Steam gets no files there");
            cove.apply(&w.scans, &w.options, &plan, &mut |_| {}).unwrap();
            assert!(covers().contains(&picked), "it comes along with the game");
        });

        w.options.choices.get_mut(&place).unwrap().look.cover = Some(Pick::Painted);
        steam.running.set(running);
        steam.log.borrow_mut().clear();
        cove(&w, &|cove| {
            let plan = cove.preview(&w.scans, &w.options).unwrap();
            assert_eq!(plan.changes, vec![], "a cover is not a change to Steam's lists");
            // The store's other pictures are still to come, because there is no internet.
            let done = Dressed::Done { shown: listens && running, offline: true };
            assert_eq!(cove.dress(&plan, &place).unwrap(), done);
            assert!(!covers().contains(&picked));
            // The same again changes no file, and Steam may still not have noticed the first time.
            let Dressed::Done { shown, .. } = cove.dress(&plan, &place).unwrap() else { panic!() };
            assert_eq!(shown, listens && running);
            assert!(steam.log.borrow().iter().all(|l| *l == "show"), "Steam must not be closed");
        });

        // Another store game cannot be fetched now, and nothing is lost over it.
        let before = covers();
        w.options.choices.get_mut(&place).unwrap().look =
            Look { store: Some(Match::App(5)), cover: Some(Pick::Painted) };
        cove(&w, &|cove| {
            let plan = cove.preview(&w.scans, &w.options).unwrap();
            assert!(matches!(cove.dress(&plan, &place).unwrap(), Dressed::Done { offline: true, .. }));
            assert_eq!(covers(), before);
            steam.running.set(true);
            cove.undo(&mut |_| {}).unwrap();
            assert_eq!(fs::read_dir(&grid).unwrap().count(), 0);
        });
    }
}

#[test]
fn a_cover_set_in_steam_is_reported_and_kept() {
    use machinecove_engine::art::Pick;
    use machinecove_engine::cove::Dressed;
    let mut w = World::new();
    let (steam, data) = (Pretend::new(), w.library.parent().unwrap().to_path_buf());
    let album = Album::new(&data, &w.dir.path().join("cache"), &Lookups::new(true));
    let place = w.scans[0].games.iter().find(|g| g.exe.is_some()).unwrap().place.clone();
    let user = RECENT_USER;
    let cove = Cove { steam: &w.steam, user, data: &data, album: &album, web: &NoInternet, control: &steam };
    let plan = cove.preview(&w.scans, &w.options).unwrap();
    cove.apply(&w.scans, &w.options, &plan, &mut |_| {}).unwrap();
    let id = plan.library.games.iter().find(|g| g.place == place).unwrap().app_id;
    let file = w.steam.shortcuts_path(user).with_file_name("grid").join(format!("{id}p.png"));
    fs::write(&file, "mine").unwrap();
    w.options.choices.entry(place.clone()).or_default().look.cover = Some(Pick::Painted);
    let plan = cove.preview(&w.scans, &w.options).unwrap();
    assert_eq!(cove.dress(&plan, &place).unwrap(), Dressed::Theirs);
    assert_eq!(fs::read(&file).unwrap(), b"mine");
    cove.undo(&mut |_| {}).unwrap();
    assert_eq!(fs::read(&file).unwrap(), b"mine");
}
