#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_core::saves::{Kind, Place, Root};
use machinecove_engine::saves::look::{Haul, Roots, Trees};
use machinecove_engine::saves::store::{self, Backup, Order, Sort, Spot};
use machinecove_engine::saves::{Step, Watch};
use machinecove_engine::{Error, Result};
use machinecove_testkit::write;
use std::cell::Cell;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Quiet;

impl Watch for Quiet {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

/// Does something at the given step.
struct At<F: Fn() -> Result<()>> {
    step: u32,
    now: Cell<u32>,
    does: F,
}

impl<F: Fn() -> Result<()>> Watch for At<F> {
    fn step(&self, _: Step) -> Result<()> {
        self.now.set(self.now.get() + 1);
        if self.now.get() == self.step { (self.does)() } else { Ok(()) }
    }
}

struct World {
    dir: tempfile::TempDir,
    game: PathBuf,
    spot: Spot,
}

fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let game = dir.path().join("Ox");
    write(game.join("Saves/one.sav"), "first").unwrap();
    write(game.join("Saves/deep/two.sav"), "second").unwrap();
    fs::create_dir_all(game.join("Saves/empty")).unwrap();
    let spot = Spot::own(&dir.path().join("data"));
    World { game, spot, dir }
}

const NOON: Duration = Duration::from_secs(1_798_718_400);

fn plenty(_: &Path) -> Result<u64> {
    Ok(u64::MAX)
}

fn saves() -> Vec<Place> {
    vec![Place { root: Root::Game, path: "Saves".into(), kind: Kind::Folder }]
}

impl World {
    fn look(&self) -> (Trees, Haul) {
        let trees = Roots { proton: None, game: Some(self.game.clone()) }.open().unwrap();
        let haul = trees.collect(&saves(), &Quiet).unwrap();
        (trees, haul)
    }

    fn make_with(&self, sort: Sort, watch: &dyn Watch, free: &dyn Fn(&Path) -> Result<u64>) -> Result<Backup> {
        let (trees, haul) = self.look();
        let order = Order {
            trees: &trees,
            haul: &haul,
            places: &saves(),
            app_id: 7,
            title: "Ox/B: C?",
            account: 22,
            sort,
            now: UNIX_EPOCH + NOON,
            free,
        };
        store::make(&self.spot, &order, watch)
    }

    fn make(&self, sort: Sort) -> Backup {
        self.make_with(sort, &Quiet, &plenty).unwrap()
    }

    fn files(&self) -> Vec<String> {
        let mut all: Vec<String> = fs::read_dir(self.spot.path())
            .into_iter()
            .flatten()
            .flat_map(|game| fs::read_dir(game.unwrap().path()).unwrap())
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .collect();
        all.sort();
        all
    }
}

#[test]
fn a_backup_holds_everything_and_says_what_it_is() {
    let w = world();
    fs::set_permissions(w.game.join("Saves/one.sav"), fs::Permissions::from_mode(0o640)).unwrap();
    let old = UNIX_EPOCH + Duration::new(1_000_000_000, 123_456_789);
    File::options().write(true).open(w.game.join("Saves/one.sav")).unwrap().set_modified(old).unwrap();
    let backup = w.make(Sort::Own);
    assert!(backup.file.ends_with("7 Ox_B_ C_/2026-12-31-120000.zip"), "{:?}", backup.file);
    assert_eq!((backup.sort, backup.bytes), (Sort::Own, fs::metadata(&backup.file).unwrap().len()));
    let details = store::check(&backup.file, &Quiet).unwrap();
    assert_eq!(Some(&details), backup.details.as_ref());
    assert_eq!((details.app_id, details.title.as_str(), details.account), (7, "Ox/B: C?", 22));
    assert_eq!((details.places.clone(), details.time()), (saves(), UNIX_EPOCH + NOON));
    let paths: Vec<&str> = details.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["Saves/deep/two.sav", "Saves/one.sav"]);
    assert_eq!((details.files[1].size, details.files[1].mode, details.files[1].time()), (5, 0o640, old));
    let folders: Vec<&str> = details.folders.iter().map(|(_, f)| f.as_str()).collect();
    assert_eq!(folders, ["Saves", "Saves/deep", "Saves/empty"]);
    // Another program can read it too.
    let mut zip = zip::ZipArchive::new(File::open(&backup.file).unwrap()).unwrap();
    let mut text = String::new();
    zip.by_name("saves/game/Saves/one.sav").unwrap().read_to_string(&mut text).unwrap();
    assert_eq!(text, "first");
    let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&backup.file), mode(w.spot.path())), (0o600, 0o700));
}

#[test]
fn odd_names_do_not_disturb_each_other() {
    let w = world();
    write(w.game.join("Saves/ONE.sav"), "capital").unwrap();
    write(w.game.join("Saves/details.json"), "not ours").unwrap();
    write(w.game.join("Saves/größe [1] *.sav"), "odd").unwrap();
    let details = store::check(&w.make(Sort::Own).file, &Quiet).unwrap();
    assert_eq!(details.files.len(), 5);
}

#[test]
fn a_taken_name_is_never_overwritten() {
    let w = world();
    let all = [w.make(Sort::Own), w.make(Sort::Safety), w.make(Sort::Own), w.make(Sort::Found)];
    assert_eq!(
        w.files(),
        [
            "2026-12-31-120000-2.zip",
            "2026-12-31-120000-after-interruption.zip",
            "2026-12-31-120000-before-restore.zip",
            "2026-12-31-120000.zip"
        ]
    );
    let sorts: Vec<Sort> = all.iter().map(|b| b.sort).collect();
    assert_eq!(sorts, [Sort::Own, Sort::Safety, Sort::Own, Sort::Found]);
    let listed = w.spot.list(7).unwrap();
    assert_eq!(listed.len(), 4);
    assert!(listed.iter().all(|b| b.details.is_some()) && w.spot.list(70).unwrap().is_empty());
}

#[test]
fn saves_that_change_meanwhile_make_it_fail() {
    let mut failed = 0;
    for step in 1.. {
        let w = world();
        let grow = At {
            step,
            now: Cell::new(0),
            does: || write(w.game.join("Saves/one.sav"), "longer now").map_err(|e| Error::new(e.to_string())),
        };
        match w.make_with(Sort::Own, &grow, &plenty) {
            Ok(backup) => {
                let details = store::check(&backup.file, &Quiet).unwrap();
                assert!([5, 10].contains(&details.files[1].size));
            }
            Err(e) => {
                failed += 1;
                assert!(e.0.contains("changed"), "{e}");
                assert!(w.files().is_empty(), "{:?}", w.files());
            }
        }
        if grow.now.get() < step {
            break;
        }
    }
    assert!(failed > 0);
}

#[test]
fn stopping_at_any_step_leaves_nothing_behind() {
    for step in 1.. {
        let w = world();
        let stop = At { step, now: Cell::new(0), does: || Err(Error::new("stopped")) };
        let result = w.make_with(Sort::Own, &stop, &plenty);
        if stop.now.get() < step {
            assert!(result.is_ok() && step > 5);
            break;
        }
        assert_eq!(result.unwrap_err().0, "stopped");
        assert!(w.files().is_empty(), "step {step}: {:?}", w.files());
    }
}

#[test]
fn too_little_space_is_noticed_first() {
    let w = world();
    let e = w.make_with(Sort::Own, &Quiet, &|_| Ok(1000)).unwrap_err();
    assert!(e.0.contains("space"), "{e}");
    assert!(w.files().is_empty());
}

#[test]
fn a_large_file_goes_through_in_pieces() {
    let w = world();
    let big = File::create(w.game.join("Saves/big.sav")).unwrap();
    big.set_len(40 * 1024 * 1024).unwrap();
    let count = At { step: 0, now: Cell::new(0), does: || Ok(()) };
    w.make_with(Sort::Own, &count, &plenty).unwrap();
    assert!(count.now.get() > 300, "Cancel has to be heard often: {}", count.now.get());
}

/// A copy of a good backup, changed by hand.
fn tampered(w: &World, change: &dyn Fn(&mut serde_json::Value), extra: Option<(&str, &str)>) -> Error {
    let good = w.make(Sort::Own);
    let mut zip = zip::ZipArchive::new(File::open(&good.file).unwrap()).unwrap();
    let bad = w.dir.path().join("bad.zip");
    let mut out = zip::ZipWriter::new(File::create(&bad).unwrap());
    let options = zip::write::SimpleFileOptions::default();
    for i in 0..zip.len() {
        let mut file = zip.by_index(i).unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        if file.name().unwrap() == "details.json" {
            let mut details = serde_json::from_slice(&bytes).unwrap();
            change(&mut details);
            bytes = serde_json::to_vec(&details).unwrap();
        }
        out.start_file(file.name().unwrap(), options).unwrap();
        out.write_all(&bytes).unwrap();
    }
    if let Some((name, target)) = extra {
        if target.is_empty() {
            out.start_file(name, options).unwrap();
        } else {
            out.add_symlink(name, target, options).unwrap();
        }
    }
    out.finish().unwrap();
    store::check(&bad, &Quiet).unwrap_err()
}

#[test]
fn backups_with_hostile_contents_are_refused() {
    use serde_json::json;
    let w = world();
    for path in ["../out.sav", "/out.sav", "Saves/../../out.sav", "Other/x.sav", "Saves", "", "Saves\\x"] {
        tampered(&w, &|d| d["files"][0]["path"] = json!(path), Some((&format!("saves/game/{path}"), "")));
    }
    tampered(&w, &|d| d["folders"][0][1] = json!("../out"), None);
    tampered(&w, &|d| d["folders"][0][1] = json!("Other"), None);
    tampered(&w, &|d| d["places"][0]["path"] = json!("../.."), None);
    // No honest backup holds all of drive C, or Windows itself.
    for (path, kind) in
        [("", "folder"), ("windows", "folder"), ("Windows/system32", "loose"), ("*/system32", "pattern")]
    {
        let wide = json!({"root": "proton", "path": path, "kind": kind});
        tampered(&w, &|d| d["places"].as_array_mut().unwrap().push(wide.clone()), None);
    }
    tampered(&w, &|d| d["files"][0]["root"] = json!("elsewhere"), None);
    tampered(&w, &|d| d["files"][0]["size"] = json!(2), None);
    tampered(&w, &|d| d["files"][0]["sha256"] = json!("00"), None);
    tampered(&w, &|d| d["version"] = json!(2), None);
    // A folder that would be hidden from everything here, and more places than there can be time for.
    let hidden = "Saves/.machinecove-restore-x/f.sav";
    tampered(&w, &|d| d["files"][0]["path"] = json!(hidden), Some((&format!("saves/game/{hidden}"), "")));
    tampered(
        &w,
        &|d| {
            d["places"]
                .as_array_mut()
                .unwrap()
                .extend((0..500).map(|i| json!({"root": "game", "path": format!("p{i}"), "kind": "folder"})))
        },
        None,
    );
    // The same file twice, a file that is also a folder, one too few and one too many.
    tampered(&w, &|d| d["files"][1] = d["files"][0].clone(), None);
    tampered(&w, &|d| d["folders"][0][1] = json!("Saves/one.sav"), None);
    tampered(&w, &|d| drop(d["files"].as_array_mut().unwrap().pop()), None);
    tampered(&w, &|_| {}, Some(("saves/game/Saves/more.sav", "")));
    let e = tampered(&w, &|_| {}, Some(("saves/game/Saves/link.sav", "/etc/passwd")));
    assert!(e.0.contains("damaged"), "{e}");
}

#[test]
fn every_kind_of_damage_is_noticed() {
    let w = world();
    let good = fs::read(w.make(Sort::Own).file).unwrap();
    let bad = w.dir.path().join("bad.zip");
    for cut in [0, 10, good.len() / 2, good.len() - 1] {
        fs::write(&bad, &good[..cut]).unwrap();
        assert!(store::check(&bad, &Quiet).is_err(), "cut off at {cut}");
    }
    // One changed bit is noticed, or it was in a part that says nothing about the saves.
    let details = store::check(&w.spot.list(7).unwrap()[0].file, &Quiet).unwrap();
    let mut noticed = 0;
    for at in 0..good.len() {
        let mut bytes = good.clone();
        bytes[at] ^= 0x10;
        fs::write(&bad, &bytes).unwrap();
        match store::check(&bad, &Quiet) {
            Ok(same) => assert_eq!(same, details, "byte {at}"),
            Err(_) => noticed += 1,
        }
    }
    assert!(noticed > good.len() / 2, "{noticed} of {}", good.len());
}

#[test]
fn a_damaged_backup_is_listed_as_such() {
    let w = world();
    let backup = w.make(Sort::Own);
    fs::write(&backup.file, "not a zip").unwrap();
    let listed = w.spot.list(7).unwrap();
    assert_eq!((listed.len(), &listed[0].details), (1, &None));
}

#[test]
fn a_chosen_drive_is_known_by_its_marker() {
    let w = world();
    let (media, card) = (w.dir.path().join("media"), w.dir.path().join("media/deck/card"));
    fs::create_dir_all(card.join("Backups")).unwrap();
    let spot = Spot::choose(&card.join("Backups")).unwrap();
    assert!(spot.is_there() && spot.path().ends_with("Backups/MachineCove saves"));
    assert_eq!(Spot::choose(&card.join("Backups")).unwrap(), spot, "the same one again");
    assert_eq!(Spot::choose(spot.path()).unwrap(), spot, "not one inside the other");

    // Another card in its place, and an empty folder where the card was.
    let away = w.dir.path().join("away");
    fs::rename(&card, &away).unwrap();
    assert!(!spot.is_there());
    fs::create_dir_all(spot.path()).unwrap();
    assert!(!spot.is_there());
    let other = World { spot: spot.clone(), ..world() };
    assert!(other.make_with(Sort::Own, &Quiet, &plenty).unwrap_err().0.contains("not there"));
    assert!(fs::read_dir(spot.path()).unwrap().next().is_none(), "nothing is written there");

    // The same card under another name.
    fs::rename(&away, media.join("deck/card1")).unwrap();
    let found = spot.found_again(&media).unwrap();
    assert!(found.is_there() && found.path().starts_with(media.join("deck/card1")));
}

#[test]
fn links_on_a_card_lead_nowhere() {
    let w = world();
    let victim = w.dir.path().join("victim");
    for contents in ["", "important"] {
        // In place of the marker, whether or not something is where it leads.
        fs::write(&victim, contents).unwrap();
        let card = w.dir.path().join(format!("card{}", contents.len()));
        fs::create_dir_all(card.join("MachineCove saves")).unwrap();
        symlink(&victim, card.join("MachineCove saves/.machinecove-saves")).unwrap();
        assert!(Spot::choose(&card).is_err());
        assert!(Spot::choose(&card.join("MachineCove saves")).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), contents);
    }
    // In place of the folder for backups.
    let (card, elsewhere) = (w.dir.path().join("card"), w.dir.path().join("elsewhere"));
    fs::create_dir_all(&card).unwrap();
    fs::create_dir_all(&elsewhere).unwrap();
    symlink(&elsewhere, card.join("MachineCove saves")).unwrap();
    assert!(Spot::choose(&card).is_err());
    fs::remove_file(card.join("MachineCove saves")).unwrap();
    // In place of the folder of a game.
    let other = World { spot: Spot::choose(&card).unwrap(), ..world() };
    symlink(&elsewhere, other.spot.path().join("7 Ox_B_ C_")).unwrap();
    assert!(other.make_with(Sort::Own, &Quiet, &plenty).is_err());
    assert!(other.spot.list(7).unwrap().is_empty());
    assert!(fs::read_dir(&elsewhere).unwrap().next().is_none());
}

#[test]
fn only_old_safety_copies_are_dropped() {
    let w = world();
    let own = w.make(Sort::Own);
    let found = w.make(Sort::Found);
    let safety: Vec<Backup> = (0..7).map(|_| w.make(Sort::Safety)).collect();
    let kept = store::keep(&safety[0]).unwrap();
    assert_eq!(kept.sort, Sort::Own);
    assert!(kept.file.exists() && !safety[0].file.exists() && kept.file != own.file);
    assert_eq!(w.spot.surplus(7, 0).unwrap(), [safety[1].file.clone()]);
    w.spot.prune(7, &[&safety[1].file]);
    assert!(safety[1].file.exists(), "the one just made is never dropped");
    w.spot.prune(7, &[&safety[6].file]);
    assert!(!safety[1].file.exists() && safety[2].file.exists() && found.file.exists() && own.file.exists());
    store::delete(&own).unwrap();
    assert!(!own.file.exists());
    assert!(store::delete(&Backup { file: w.game.join("ox.exe"), ..own }).is_err());
}

#[test]
fn time_does_not_go_wrong_before_1970() {
    let w = world();
    let old = UNIX_EPOCH - Duration::new(5, 250_000_000);
    File::options().write(true).open(w.game.join("Saves/one.sav")).unwrap().set_modified(old).unwrap();
    assert_eq!(w.make(Sort::Own).details.unwrap().files[1].time(), old);
    assert!(SystemTime::now() > old);
}

#[test]
fn a_backup_with_impossible_places_is_not_even_described() {
    use serde_json::json;
    // The pages use the places of a backup before all of it is checked.
    let w = world();
    let good = w.make(Sort::Own);
    let bad = w.dir.path().join("bad.zip");
    let long = "*".repeat(5000);
    for (root, path, kind) in [
        ("game", "../..", "folder"),
        ("game", long.as_str(), "pattern"),
        ("proton", "", "folder"),
        ("proton", "windows", "folder"),
    ] {
        let place = json!({"root": root, "path": path, "kind": kind});
        tampered(&w, &|d| d["places"].as_array_mut().unwrap().push(place.clone()), None);
        fs::copy(&bad, &good.file).unwrap();
        let listed = w.spot.list(7).unwrap();
        assert!(listed.iter().any(|b| b.file == good.file && b.details.is_none()), "{root}: {path:.20}");
    }
}
