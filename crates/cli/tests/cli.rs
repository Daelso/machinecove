#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_testkit::setup::{FakeSetup, When};
use machinecove_testkit::{self as kit, FakeExe, FakeSteam, write};
use std::collections::BTreeMap;
use std::fs;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

struct Demo {
    dir: tempfile::TempDir,
}

impl Demo {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        kit::ffrs(&dir.path().join("Games")).unwrap();
        write(dir.path().join("Games/Collection/alpha.exe"), FakeExe::gui().build()).unwrap();
        write(dir.path().join("Games/Collection/beta.exe"), FakeExe::gui().build()).unwrap();
        FakeSteam::create(&dir.path().join("home/.local/share/Steam")).unwrap();
        Self { dir }
    }

    fn steam(&self) -> PathBuf {
        self.dir.path().join("home/.local/share/Steam")
    }

    /// Only the pretend Steam is on the PATH, so a test can never close or start a real one.
    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_machinecove"));
        command
            .args(args)
            .current_dir(self.dir.path())
            .env("HOME", self.dir.path().join("home"))
            .env("PATH", self.dir.path().join("bin"))
            .env("MACHINECOVE_OFFLINE", "1")
            .env_remove("XDG_DATA_HOME")
            .env_remove("XDG_CACHE_HOME")
            .stdin(Stdio::null());
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        self.command(args).output().unwrap()
    }

    #[track_caller]
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    }

    #[track_caller]
    fn fails(&self, args: &[&str]) -> String {
        let out = self.run(args);
        assert!(!out.status.success());
        String::from_utf8(out.stderr).unwrap()
    }
}

fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, std::time::SystemTime)> {
    let mut all = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(d).unwrap().flatten() {
            let m = e.metadata().unwrap();
            if m.is_dir() {
                stack.push(e.path());
            }
            all.insert(e.path(), (m.len(), m.modified().unwrap()));
        }
    }
    all
}

#[test]
fn scan_lists_games_and_explains_on_request() {
    let demo = Demo::new();
    let out = demo.ok(&["scan", "Games", "--settle", "0"]);
    let line = out.lines().find(|l| l.contains("FINAL FANTASY RESONANCE")).unwrap();
    assert!(line.contains("FFRS.exe") && line.trim_start().starts_with("ready"), "{out}");
    assert!(out.lines().any(|l| l.contains("Collection") && l.trim_start().starts_with("check")), "{out}");
    assert!(!out.contains("Unreal"));
    assert!(demo.ok(&["scan", "Games", "--settle", "0", "--explain"]).contains("Unreal's starter program"));
}

#[test]
fn installers_from_gog_are_listed_and_explained() {
    let demo = Demo::new();
    let games = demo.dir.path().join("Games");
    let cave = |build: &str| FakeSetup::gog("1", "Dark Cave").version("1.4").build_id(build).file("a", b"a");
    cave("77").write(&games, "setup_cave").unwrap();
    let bats = FakeSetup::gog("2", "Bats").addon_of("1").version("1.5").file("b", b"b");
    bats.write(&games, "setup_bats").unwrap();
    let odd = FakeSetup::gog("4", "Odd Bats").addon_of("1").file_when("c", b"c", &When::check("SomethingNew('x')"));
    odd.write(&games, "setup_odd").unwrap();
    let lake = FakeSetup::gog("3", "Deep Lake").file("a", &[1; 500]).in_slices(300);
    lake.write(&games, "setup_lake").unwrap();
    fs::remove_file(games.join("setup_lake-1.bin")).unwrap();

    let plain = demo.ok(&["scan", "Games", "--settle", "0"]);
    let line = |out: &str, title: &str| out.lines().find(|l| l.contains(title)).unwrap_or_default().trim().to_string();
    let cave_line = line(&plain, "Dark Cave");
    assert!(cave_line.starts_with("ready to install"), "{plain}");
    assert!(cave_line.ends_with("setup_cave.exe  |  version 1.4"), "{plain}");
    let lake_line = line(&plain, "Deep Lake");
    assert!(lake_line.starts_with("cannot install") && lake_line.contains("A part is missing: setup_lake-1.bin"));
    assert!(!plain.contains("Bats"), "{plain}");

    let full = demo.ok(&["scan", "Games", "--settle", "0", "--explain"]);
    assert!(full.contains("GOG's number 1, version 1.4, build 77"), "{full}");
    assert!(full.contains("With the DLC Bats  |  setup_bats.exe  |  version 1.5, build 123456"), "{full}");
    let odd = "The DLC Odd Bats cannot go in  |  setup_odd.exe  |  MachineCove cannot read this installer: ";
    assert!(full.contains(odd), "{full}");
    let plan = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--take-over", "all"]);
    assert!(plan.contains("  Dark Cave: Ready to install, version 1.4"), "{plan}");
    assert!(!plan.contains("+ add Dark Cave"), "{plan}");

    write(games.join("Cave/cave.exe"), FakeExe::gui().build()).unwrap();
    write(games.join("Cave/goggame-1.info"), kit::gog_notes("Dark Cave", "1", "1", None)).unwrap();
    let passed = "passed over       Dark Cave                setup_cave.exe  |  is installed already in";
    assert!(!demo.ok(&["scan", "Games", "--settle", "0"]).contains("installed already"));
    let full = demo.ok(&["scan", "Games", "--settle", "0", "--explain"]);
    assert!(full.contains(passed), "{full}");
}

#[test]
fn what_is_left_of_installs_is_explained() {
    let demo = Demo::new();
    let games = demo.dir.path().join("Games");
    let data = demo.dir.path().join("home/.local/share/machinecove");
    demo.ok(&["scan", "Games", "--explain"]);
    assert!(!data.exists(), "a scan makes nothing");

    let id = "0123456789abcdef0123456789abcdef";
    let file = format!(r#"{{ "path": "gone.dat", "size": 5, "sha256": "{}" }}"#, "0".repeat(64));
    let record = format!(
        r#"{{ "format": 1, "id": "{id}", "number": 1, "state": "placing", "root": "{}", "name": "Cave",
            "title": "Cave", "language": "en-US", "products": [], "files": [{file}], "installers": [] }}"#,
        games.display()
    );
    write(data.join(format!("installs/{id}.json")), record).unwrap();
    write(data.join("installs/broken.json"), "{").unwrap();
    write(data.join("installs/newer.json"), r#"{ "format": 9 }"#).unwrap();
    write(games.join("Cave/cave.exe"), FakeExe::gui().build()).unwrap();
    write(games.join(".machinecove-install-7f/cave.exe"), FakeExe::gui().build()).unwrap();

    let plain = demo.ok(&["scan", "Games", "--settle", "0"]);
    let cave = plain.lines().find(|l| l.contains("Cave")).unwrap().trim();
    assert!(cave.starts_with("interrupted ") && cave.ends_with("installing it did not come to its end"), "{plain}");
    assert!(!plain.contains("damaged") && !plain.contains("newer") && !plain.contains(".machinecove"), "{plain}");
    let full = demo.ok(&["scan", "Games", "--settle", "0", "--explain"]);
    let has = |start: &str, end: &str| full.lines().any(|l| l.contains(start) && l.contains(end));
    assert!(has("installs/broken.json", "damaged") && has("installs/newer.json", "newer version"), "{full}");
    assert!(has(".machinecove-install-7f", "no record says so"), "{full}");
    let plan = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--include-uncertain"]);
    assert!(plan.contains("  Cave: installing was interrupted") && !plan.contains("+ add Cave"), "{plan}");
}

#[test]
fn dry_run_says_what_would_change_and_writes_nothing() {
    let demo = Demo::new();
    let before = snapshot(demo.dir.path());
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0"]);
    for part in [
        "nothing has been changed",
        "Captain",
        "FINAL FANTASY RESONANCE",
        "FFRS.exe",
        "Proton Experimental",
        "shortcuts.vdf",
        "config.vdf",
    ] {
        assert!(out.contains(part), "missing {part:?} in:\n{out}");
    }
    assert_eq!(snapshot(demo.dir.path()), before);
}

#[test]
fn an_account_can_be_picked_by_name() {
    let demo = Demo::new();
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--user", "other player"]);
    assert!(out.contains("Other Player (11111)"), "{out}");
    assert!(demo.fails(&["apply", "Games", "--dry-run", "--user", "nobody"]).contains("Captain"));
}

#[test]
fn a_missing_proton_version_comes_with_instructions() {
    let demo = Demo::new();
    let out = demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--proton", "proton-stable"]);
    assert!(out.contains("Proton 11.0 is not installed"), "{out}");
}

#[test]
fn nothing_is_written_without_a_yes() {
    let demo = Demo::new();
    let before = snapshot(demo.dir.path());
    assert!(demo.fails(&["apply", "Games", "--settle", "0"]).contains("--yes"));
    assert_eq!(snapshot(demo.dir.path()), before);
}

#[test]
fn a_missing_proton_version_stops_a_real_apply() {
    let demo = Demo::new();
    let before = snapshot(demo.dir.path());
    let args = ["apply", "Games", "--settle", "0", "--yes", "--proton", "proton-stable"];
    assert!(demo.fails(&args).contains("Proton 11.0 is not installed"));
    assert_eq!(snapshot(demo.dir.path()), before);
}

/// A stand-in for Steam: a process called "steam", and a "steam" command that starts and stops it.
struct PretendSteam {
    dir: PathBuf,
}

impl PretendSteam {
    fn start(demo: &Demo) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let root = demo.steam();
        fs::create_dir_all(root.join("ubuntu12_32")).unwrap();
        fs::copy("/bin/sleep", root.join("ubuntu12_32/steam")).unwrap();
        let dir = demo.dir.path().join("bin");
        let script = format!(
            "#!/bin/sh\ncd '{}' || exit 1\necho \"${{1:-start}}\" >> log\nif [ \"$1\" = -shutdown ]; then read -r p < pid; kill \"$p\"; else '{}/ubuntu12_32/steam' 120 & echo $! > pid; fi\n",
            dir.display(),
            root.display()
        );
        write(dir.join("steam"), script).unwrap();
        fs::set_permissions(dir.join("steam"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(Command::new(dir.join("steam")).status().unwrap().success());
        Self { dir }
    }

    fn log(&self) -> String {
        fs::read_to_string(self.dir.join("log")).unwrap()
    }
}

impl Drop for PretendSteam {
    fn drop(&mut self) {
        let _ = Command::new(self.dir.join("steam")).arg("-shutdown").status();
    }
}

// One test, because the pretend "steam" command would confuse others running at the same time.
#[test]
fn apply_undo_and_restore_work_around_a_running_steam() {
    let demo = Demo::new();
    let steam = PretendSteam::start(&demo);
    let shortcuts = demo.steam().join("userdata/22222/config/shortcuts.vdf");
    let original = fs::read(&shortcuts).unwrap();

    let out = demo.ok(&["apply", "Games", "--settle", "0", "--yes"]);
    assert!(out.contains("Closing Steam") && out.contains("Done"), "{out}");
    assert!(!out.contains("Dry run"), "{out}");
    let applied = fs::read(&shortcuts).unwrap();
    assert_ne!(applied, original);
    assert_eq!(steam.log(), "start\n-shutdown\nstart\n");
    let grid = shortcuts.with_file_name("grid");
    let list = machinecove_core::shortcuts::Shortcuts::parse(&applied).unwrap().list();
    let icon = Path::new(&list.last().unwrap().icon);
    assert!(icon.is_absolute() && icon.is_file(), "{icon:?}");
    assert_eq!(fs::read_dir(&grid).unwrap().count(), 4, "a painted cover, wide picture, banner and icon");

    let again = demo.ok(&["apply", "Games", "--settle", "0", "--yes"]);
    assert!(again.contains("up to date"), "{again}");
    assert_eq!(steam.log().lines().count(), 3, "Steam must not restart for nothing");

    assert!(demo.fails(&["undo"]).contains("--yes"));
    let out = demo.ok(&["undo", "--yes"]);
    assert!(out.contains("added FINAL FANTASY RESONANCE"), "{out}");
    assert_eq!(fs::read(&shortcuts).unwrap(), original);
    assert_eq!(fs::read_dir(&grid).unwrap().count(), 0);
    assert!(demo.fails(&["undo", "--yes"]).contains("nothing to undo"));

    let list = demo.ok(&["restore"]);
    assert!(list.contains("0001-") && list.contains("added FINAL FANTASY RESONANCE"), "{list}");
    fs::write(&shortcuts, "ruined").unwrap();
    demo.ok(&["restore", "1", "--yes"]);
    assert_eq!(fs::read(&shortcuts).unwrap(), original);

    // The switch in the window counts here too. Settings that cannot be read may hold a no.
    let settings = demo.dir.path().join("home/.local/share/machinecove/settings.json");
    for (text, asks) in [(r#"{"version":1,"lookups":false}"#, false), ("damaged", false), (r#"{"version":1}"#, true)] {
        fs::write(&settings, text).unwrap();
        let web = TcpListener::bind("127.0.0.1:0").unwrap();
        web.set_nonblocking(true).unwrap();
        let mut apply = demo.command(&["apply", "Games", "--settle", "0", "--yes"]);
        apply.env_remove("MACHINECOVE_OFFLINE");
        apply.env("MACHINECOVE_PRETEND_WEB", web.local_addr().unwrap().port().to_string());
        let mut child = apply.stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let mut asked = false;
        let done = loop {
            // Hangs up at once, like a site that is down.
            asked |= web.accept().is_ok();
            if let Some(done) = child.try_wait().unwrap() {
                break done;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert!(done.success(), "{text}");
        assert_eq!(asked, asks, "{text}");
        demo.ok(&["undo", "--yes"]);
    }
}

#[test]
fn an_unreachable_update_site_is_a_plain_error() {
    let demo = Demo::new();
    // A server that hangs up at once. An unused port would do, but some systems never answer on those.
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    std::thread::spawn(move || server.incoming().for_each(drop));
    let out = demo.command(&["update", "--check"]).env("MACHINECOVE_UPDATE_URL", url).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("the download failed"));
    assert!(demo.fails(&["update", "--go-back"]).contains("no earlier version"));
}

#[test]
fn no_steam_and_no_folder_are_plain_errors() {
    let demo = Demo::new();
    assert!(demo.fails(&["scan", "Nowhere"]).contains("Nowhere"));
    assert!(demo.fails(&["apply", "Games", "--dry-run", "--steam-root", "Games"]).contains("no Steam installation"));
}

#[test]
fn file_names_cannot_send_codes_to_the_terminal() {
    let demo = Demo::new();
    let games = demo.dir.path().join("Games");
    write(
        games.join("Bad\u{1b}[2J\u{202e}Name/ga\u{1b}]0;x\u{7}me.exe"),
        FakeExe::gui().product("Q\u{1b}[31m Quest").build(),
    )
    .unwrap();
    write(games.join("Copying/a\u{1b}[2J.pak.filepart"), "x").unwrap();
    let mut out = demo.ok(&["scan", "Games", "--settle", "0", "--explain"]);
    out += &demo.ok(&["apply", "Games", "--dry-run", "--settle", "0", "--include-uncertain"]);
    out += &demo.fails(&["scan", "No\u{1b}[2Jwhere"]);
    assert!(!out.chars().any(|c| (c.is_control() && c != '\n') || c == '\u{202e}'), "{out:?}");
}

#[test]
fn the_launcher_starts_this_very_program() {
    let demo = Demo::new();
    let file = demo.dir.path().join("home/.local/share/applications/io.github.daelso.machinecove.desktop");
    demo.ok(&["launcher"]);
    let line = format!("Exec=\"{}\"", env!("CARGO_BIN_EXE_machinecove"));
    assert!(fs::read_to_string(&file).unwrap().lines().any(|l| l == line));
    demo.ok(&["launcher", "--remove"]);
    assert!(!file.exists());
}

#[test]
fn an_appimage_asks_for_its_own_kind_of_update() {
    let demo = Demo::new();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", server.local_addr().unwrap());
    let asked = std::thread::spawn(move || {
        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(server.accept().unwrap().0), &mut line).unwrap();
        line
    });
    let program = Path::new(env!("CARGO_BIN_EXE_machinecove"));
    let mut update = demo.command(&["update", "--check"]);
    update.env("MACHINECOVE_UPDATE_URL", url);
    update.env("APPIMAGE", demo.dir.path().join("M.AppImage")).env("APPDIR", program.parent().unwrap());
    let mut update = update.stderr(Stdio::null()).spawn().unwrap();
    assert!(asked.join().unwrap().starts_with("GET /latest-appimage.json "));
    let _ = update.kill();
    let _ = update.wait();
}
