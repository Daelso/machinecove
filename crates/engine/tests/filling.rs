//! Banners, logos and icons: gaps are filled, and nothing that is the user's is touched.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use machinecove_engine::album::{Album, Titled};
use machinecove_engine::art::{Kind, Look, Match, Pick, inside, painted};
use machinecove_engine::key::Key;
use machinecove_engine::steam::Steam;
use machinecove_engine::web::{Download, Lookups, Reply, Trouble};
use machinecove_engine::{Error, Result};
use machinecove_testkit::{FakeExe, FakeSteam, RECENT_USER, write};
use std::collections::BTreeMap;
use std::fs;
use std::io::Cursor;
use std::path::PathBuf;
use std::sync::Mutex;

const KEY: &str = "0123456789abcdef0123456789abcdef";
const GREEN: [u8; 3] = [0, 200, 0];

fn encoded(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn plain(w: u32, h: u32, colour: [u8; 3]) -> Vec<u8> {
    encoded(&RgbImage::from_pixel(w, h, Rgb(colour)).into(), ImageFormat::Png)
}

/// A pretend store and SteamGridDB. The store knows Darkwood, with a cover and nothing else.
struct Net {
    offline: bool,
    trouble: Option<Trouble>,
    /// The kinds that SteamGridDB has, by the name of its list.
    has: Vec<&'static str>,
    /// The game that SteamGridDB finds by name.
    named: &'static str,
    asked: Mutex<Vec<String>>,
}

fn net(has: &[&'static str]) -> Net {
    Net { offline: false, trouble: None, has: has.to_vec(), named: "Hidden Gem", asked: Mutex::default() }
}

impl Net {
    fn griddb(&self) -> usize {
        self.asked.lock().unwrap().iter().filter(|a| a.contains("steamgriddb")).count()
    }
}

impl Download for Net {
    fn get(&self, url: &str, _: u64) -> Result<Option<Vec<u8>>> {
        self.asked.lock().unwrap().push(url.into());
        if self.offline {
            return Err(Error::new("offline"));
        }
        if url.contains("SearchSuggestions") {
            let item = r#"{"type":0,"appid":7,"name":"Darkwood","assets":{"asset_url_format":"steam/apps/7/${FILENAME}","library_capsule":"cover.png"}}"#;
            let items = if url.contains("Darkwood") { item } else { "" };
            return Ok(Some(format!(r#"{{"response":{{"store_items":[{items}]}}}}"#).into()));
        }
        if url.contains("steamgriddb") {
            return Ok(Some(plain(200, 100, GREEN)));
        }
        Ok(url.ends_with("cover.png").then(|| plain(20, 30, [200, 0, 0])))
    }

    fn ask(&self, url: &str, _: u64, key: &Key) -> std::result::Result<Reply, Trouble> {
        assert_eq!(*key, Key::parse(KEY.as_bytes()).unwrap());
        self.asked.lock().unwrap().push(url.into());
        if let Some(trouble) = &self.trouble {
            return Err(trouble.clone());
        }
        let path = url.strip_prefix("https://www.steamgriddb.com/api/v2/").unwrap();
        if path.starts_with("search") {
            return Ok(Reply::Body(format!(r#"{{"data":[{{"id":5,"name":"{}"}}]}}"#, self.named).into()));
        }
        assert!(["types=static", "nsfw=false", "humor=false", "epilepsy=false"].iter().all(|p| url.contains(p)));
        let list = if url.contains("dimensions=920x430") { "wide" } else { path.split('/').next().unwrap() };
        if !self.has.contains(&list) {
            return Ok(Reply::Missing);
        }
        let cdn = "https://cdn2.steamgriddb.com";
        let two = format!(
            r#"{{"data":[{{"url":"https://example.com/x.png","thumb":""}},{{"url":"{cdn}/{list}.png","thumb":""}}]}}"#
        );
        Ok(Reply::Body(two.into()))
    }
}

const ALL: [&str; 5] = ["grids", "wide", "heroes", "logos", "icons"];

struct World {
    lookups: Lookups,
    dir: tempfile::TempDir,
    steam: Steam,
    grid: PathBuf,
    exe: Option<PathBuf>,
    look: Look,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let grid = fake.shortcuts(RECENT_USER).with_file_name("grid");
        Self {
            steam: Steam::open(&fake.root).unwrap(),
            grid,
            dir,
            exe: None,
            look: Look::default(),
            lookups: Lookups::new(true),
        }
    }

    fn with_key() -> Self {
        let w = Self::new();
        w.add_key();
        w
    }

    fn add_key(&self) {
        fs::write(self.dir.path().join("steamgriddb.key"), KEY).unwrap();
    }

    fn album(&self) -> Album {
        Album::new(self.dir.path(), &self.dir.path().join("cache"), &self.lookups)
    }

    fn game(&self, title: &str) -> [Titled; 1] {
        [Titled { app_id: 99, title: title.into(), look: self.look.clone(), exe: self.exe.clone() }]
    }

    fn wants(&self, title: &str) -> bool {
        !self.album().wanting(&self.steam, RECENT_USER, &self.game(title)).is_empty()
    }

    fn illustrate(&self, title: &str, net: &Net) -> usize {
        let found = self.album().gather(&self.steam, RECENT_USER, &self.game(title), net, &|| {});
        self.album().place(&self.steam, RECENT_USER, &found).unwrap()
    }

    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let entries = fs::read_dir(&self.grid).into_iter().flatten().flatten();
        entries.map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap())).collect()
    }

    fn names(&self) -> Vec<String> {
        self.files().into_keys().collect()
    }

    /// Whether the picture whose name starts like this came from SteamGridDB.
    fn is_green(&self, name: &str) -> bool {
        let files = self.files();
        let (_, bytes) = files.iter().find(|(n, _)| n.split('.').next() == Some(name)).unwrap();
        let picture = image::load_from_memory(bytes).unwrap().into_rgb8();
        let p = picture.get_pixel(1, 1);
        p[0] < 30 && p[1] > 180 && p[2] < 30
    }

    /// As an earlier version left it: only a cover, with a record of it.
    fn as_before(&self, title: &str, net: &Net) {
        self.illustrate(title, net);
        let record = self.dir.path().join("pictures.json");
        let mut list: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
        list.as_array_mut().unwrap().retain(|g| {
            let file = g["file"].as_str().unwrap();
            let keep = file.contains("99p.") || file.contains("99.");
            if !keep {
                fs::remove_file(file).unwrap();
            }
            keep
        });
        fs::write(&record, list.to_string()).unwrap();
    }
}

#[test]
fn what_the_store_lacks_comes_from_steamgriddb() {
    let w = World::with_key();
    w.illustrate("Darkwood", &net(&ALL));
    assert_eq!(w.names(), ["99.jpg", "99_hero.jpg", "99_icon.png", "99_logo.jpg", "99p.png"]);
    assert!(!w.is_green("99p"), "the store's own cover comes first");
    for name in ["99", "99_hero", "99_logo", "99_icon"] {
        assert!(w.is_green(name), "{name}");
    }
    assert!(!w.wants("Darkwood"));
}

#[test]
fn a_game_the_store_does_not_know_can_get_everything_by_its_name() {
    let w = World::with_key();
    w.illustrate("Hidden Gem", &net(&ALL));
    assert!(["99p", "99", "99_hero", "99_logo", "99_icon"].iter().all(|n| w.is_green(n)));
    assert!(!w.wants("Hidden Gem"), "a real cover is not a stopgap");
    // The window shows the same cover beforehand.
    let cover = w.album().cover("Hidden Gem", &Look::default(), &net(&ALL)).unwrap();
    assert_eq!(cover, w.files()["99p.jpg"]);
}

#[test]
fn a_game_with_another_name_is_not_taken() {
    let w = World::with_key();
    w.illustrate("Hidden Gem 2", &net(&ALL));
    assert_eq!(w.names(), ["99.png", "99_hero.png", "99_icon.png", "99p.png"]);
    assert!(!w.is_green("99_hero"));
}

#[test]
fn without_a_key_or_after_none_of_these_steamgriddb_is_not_asked() {
    let (w, web) = (World::new(), net(&ALL));
    w.illustrate("Darkwood", &web);
    assert_eq!(web.griddb(), 0);
    assert_eq!(w.names(), ["99_hero.png", "99_icon.png", "99p.png"]);

    let mut w = World::with_key();
    w.look.store = Some(Match::Nothing);
    w.illustrate("Hidden Gem", &web);
    assert_eq!(web.griddb(), 0);
}

#[test]
fn a_later_key_replaces_painted_pictures() {
    let w = World::new();
    w.illustrate("Hidden Gem", &net(&ALL));
    assert!(!w.is_green("99_hero") && !w.is_green("99p"));
    w.add_key();
    assert_eq!(w.illustrate("Hidden Gem", &net(&["heroes"])), 1);
    assert!(w.is_green("99_hero") && !w.is_green("99p"), "each one by itself");
    let files = w.files();
    assert_eq!(w.illustrate("Hidden Gem", &net(&["heroes"])), 0);
    // Without the key and what was fetched, the banner is still better than a painted one.
    fs::remove_file(w.dir.path().join("steamgriddb.key")).unwrap();
    fs::remove_dir_all(w.dir.path().join("cache")).unwrap();
    assert_eq!(w.illustrate("Hidden Gem", &net(&[])), 0);
    assert_eq!(w.files(), files);
}

#[test]
fn games_from_an_earlier_version_are_caught_up_once() {
    for title in ["Darkwood", "Hidden Gem"] {
        let w = World::new();
        w.as_before(title, &net(&[]));
        let before = w.files();
        assert!(!before.keys().any(|n| n.contains('_')));
        assert!(w.wants(title));
        assert_eq!(w.illustrate(title, &net(&[])), 1, "{title}");
        let after = w.files();
        assert!(after.contains_key("99_hero.png") && after.contains_key("99_icon.png"));
        assert!(before.iter().all(|(n, b)| after[n] == *b), "what was there stays");
        assert_eq!(w.illustrate(title, &net(&[])), 0);
    }
}

#[test]
fn next_to_the_users_own_pictures_only_gaps_are_filled() {
    let w = World::with_key();
    fs::create_dir_all(&w.grid).unwrap();
    fs::write(w.grid.join("99p.png"), "mine").unwrap();
    fs::write(w.grid.join("99_logo.png"), "mine too").unwrap();
    assert_eq!(w.illustrate("Darkwood", &net(&ALL)), 1);
    let files = w.files();
    assert_eq!((&files["99p.png"][..], &files["99_logo.png"][..]), (&b"mine"[..], &b"mine too"[..]));
    assert!(w.is_green("99_hero") && w.is_green("99_icon") && files.len() == 5);
    assert!(!w.wants("Darkwood"));
}

#[test]
fn a_banner_the_user_took_away_stays_away() {
    let w = World::with_key();
    w.illustrate("Darkwood", &net(&ALL));
    fs::remove_file(w.grid.join("99_hero.jpg")).unwrap();
    assert!(!w.wants("Darkwood"));
    assert_eq!(w.illustrate("Darkwood", &net(&ALL)), 0);
    assert!(!w.names().iter().any(|n| n.contains("hero")));

    // The same for a painted one, whose game is looked up again and again.
    let w = World::new();
    w.illustrate("Hidden Gem", &net(&[]));
    fs::remove_file(w.grid.join("99_hero.png")).unwrap();
    w.add_key();
    w.illustrate("Hidden Gem", &net(&["heroes"]));
    assert!(!w.names().iter().any(|n| n.contains("hero")));
}

#[test]
fn while_steamgriddb_is_busy_nothing_painted_takes_its_place() {
    let w = World::with_key();
    let busy = Net { trouble: Some(Trouble::Busy), ..net(&ALL) };
    w.illustrate("Darkwood", &busy);
    assert_eq!(w.names(), ["99p.png"]);
    assert!(w.wants("Darkwood"));
    w.illustrate("Darkwood", &net(&ALL));
    assert!(w.is_green("99_hero") && !w.wants("Darkwood"));

    // A game without any cover does get a painted one, until there is an answer.
    let w = World::with_key();
    w.illustrate("Hidden Gem", &busy);
    assert_eq!(w.names().len(), 4);
    assert_eq!(w.illustrate("Hidden Gem", &busy), 0);
    w.illustrate("Hidden Gem", &net(&ALL));
    assert!(w.is_green("99_hero") && w.is_green("99p"));
}

#[test]
fn offline_gaps_wait_and_the_users_cover_stays() {
    let w = World::new();
    fs::create_dir_all(&w.grid).unwrap();
    fs::write(w.grid.join("99p.png"), "mine").unwrap();
    w.illustrate("Darkwood", &Net { offline: true, ..net(&[]) });
    assert_eq!(w.names(), ["99p.png"]);
    assert!(w.wants("Darkwood"));
}

#[test]
fn a_refused_key_counts_as_none_and_is_tried_once() {
    let w = World::with_key();
    let web = Net { trouble: Some(Trouble::Refused), ..net(&ALL) };
    let games: Vec<Titled> =
        (0..30).map(|i| Titled { app_id: i, title: format!("Game {i}"), look: Look::default(), exe: None }).collect();
    let found = w.album().gather(&w.steam, RECENT_USER, &games, &web, &|| {});
    w.album().place(&w.steam, RECENT_USER, &found).unwrap();
    assert!(web.griddb() <= 6, "at most once for each game looked up at that moment: {}", web.griddb());
    assert!((0..30).all(|i| w.grid.join(format!("{i}_hero.png")).is_file()));
}

#[test]
fn steamgriddb_is_asked_once_and_the_answer_is_kept() {
    let (w, web) = (World::with_key(), net(&["heroes"]));
    w.illustrate("Hidden Gem", &web);
    let asked = web.griddb();
    fs::remove_dir_all(&w.grid).unwrap();
    w.illustrate("Hidden Gem", &web);
    assert_eq!(web.griddb(), asked);
    assert!(w.is_green("99_hero"));
}

#[test]
fn a_picked_or_painted_cover_still_gets_the_rest() {
    let mut w = World::with_key();
    w.look.cover = Some(Pick::Painted);
    w.illustrate("Hidden Gem", &net(&ALL));
    assert!(!w.is_green("99p") && w.is_green("99_hero") && w.is_green("99_icon"));
}

// ---- looking online is turned off

#[test]
fn while_looking_is_off_nothing_is_asked_and_new_games_are_painted() {
    let mut w = World::with_key();
    w.lookups.turn(false);
    let web = net(&ALL);
    assert_eq!(w.illustrate("Darkwood", &web), 1);
    assert_eq!(web.asked.lock().unwrap().len(), 0, "no title may leave this computer");
    assert_eq!(w.names(), ["99.png", "99_hero.png", "99_icon.png", "99p.png"]);
    assert_eq!(w.album().cover("Darkwood", &Look::default(), &web), None);
    assert!(!w.wants("Darkwood"), "only looking online could bring more");
    // A new title is painted again, once.
    assert_eq!(w.illustrate("Dark Wood 2", &web), 1);
    assert!(!w.wants("Dark Wood 2"));

    // The user's own cover gets painted pictures around it.
    fs::remove_dir_all(&w.grid).unwrap();
    fs::remove_file(w.dir.path().join("pictures.json")).unwrap();
    let shelf = w.album().shelf().keep(&plain(600, 900, [0, 0, 200])).unwrap();
    w.look.cover = Some(Pick::Picked(shelf));
    assert_eq!(w.illustrate("Darkwood", &web), 1);
    assert!(w.names().iter().any(|n| n == "99_hero.png") && w.names().iter().any(|n| n == "99_icon.png"));
    assert!(!w.wants("Darkwood"));
    assert_eq!(web.asked.lock().unwrap().len(), 0);

    // Back on, the real ones take their place and the pick stays.
    w.lookups.turn(true);
    assert!(w.wants("Darkwood"));
    w.illustrate("Darkwood", &web);
    assert!(w.is_green("99_hero") && w.is_green("99_icon") && !w.is_green("99p"));
    assert!(!w.wants("Darkwood"));
}

#[test]
fn turning_looking_off_loses_no_picture_and_turning_it_on_catches_up() {
    let w = World::with_key();
    w.illustrate("Hidden Gem", &net(&ALL));
    let found = w.files();
    w.lookups.turn(false);
    assert!(!w.wants("Hidden Gem") && !w.wants("Hidden Gem II"), "a found picture is better than a painted one");
    assert_eq!(w.illustrate("Hidden Gem II", &net(&ALL)), 0);
    assert_eq!(w.files(), found);
    w.lookups.turn(true);
    assert!(w.wants("Hidden Gem II"));

    // A game that was painted meanwhile.
    let w = World::with_key();
    w.lookups.turn(false);
    w.illustrate("Hidden Gem", &net(&ALL));
    w.lookups.turn(true);
    assert_eq!(w.illustrate("Hidden Gem", &net(&ALL)), 1);
    assert!(w.is_green("99p") && w.is_green("99_hero") && !w.wants("Hidden Gem"));
}

#[test]
fn older_games_with_gaps_do_not_ask_while_looking_is_off() {
    let w = World::new();
    w.as_before("Darkwood", &net(&[]));
    w.lookups.turn(false);
    assert!(!w.wants("Darkwood"));
    w.lookups.turn(true);
    assert!(w.wants("Darkwood"));
}

#[test]
fn a_cover_can_still_be_changed_to_a_painted_one_while_looking_is_off() {
    let mut w = World::with_key();
    w.illustrate("Hidden Gem", &net(&ALL));
    w.lookups.turn(false);
    w.look.store = Some(Match::Nothing);
    assert_eq!(w.illustrate("Hidden Gem", &net(&ALL)), 1);
    assert!(!w.is_green("99p") && !w.wants("Hidden Gem"));
}

#[test]
fn pictures_fetched_long_ago_still_count_while_looking_is_off() {
    let w = World::with_key();
    w.illustrate("Hidden Gem", &net(&ALL));
    // The note that the store does not know this game has run out.
    let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(60 * 24 * 60 * 60);
    let mut notes = 0;
    for folder in fs::read_dir(w.dir.path().join("cache")).unwrap().flatten() {
        if let Ok(note) = fs::File::options().write(true).open(folder.path().join("unknown")) {
            note.set_modified(long_ago).unwrap();
            notes += 1;
        }
    }
    assert_eq!(notes, 1);
    w.lookups.turn(false);
    let web = net(&ALL);
    assert!(w.album().cover("Hidden Gem", &Look::default(), &web).is_some());
    let before = w.files();
    fs::remove_file(w.grid.join(before.keys().find(|n| n.starts_with("99p")).unwrap())).unwrap();
    w.illustrate("Hidden Gem", &web);
    assert_eq!(w.files(), before);
    assert!(!w.wants("Hidden Gem"));

    // Even without them, a painted picture does not take the place of a found one.
    fs::remove_dir_all(w.dir.path().join("cache")).unwrap();
    fs::remove_file(w.grid.join(before.keys().find(|n| n.starts_with("99p")).unwrap())).unwrap();
    w.illustrate("Hidden Gem", &web);
    assert!(w.is_green("99_hero") && w.is_green("99_icon") && w.names().iter().any(|n| n.starts_with("99_logo")));
    assert!(!w.is_green("99p") && !w.wants("Hidden Gem"));
    w.lookups.turn(true);
    w.illustrate("Hidden Gem", &web);
    assert_eq!(w.files(), before);
}

#[test]
fn a_painted_cover_follows_a_new_title_even_when_nothing_can_be_looked_up() {
    for off in [true, false] {
        let mut w = World::with_key();
        w.look.cover = Some(Pick::Painted);
        w.illustrate("Hidden Gem", &Net { trouble: Some(Trouble::Busy), ..net(&ALL) });
        let before = w.files()["99p.png"].clone();
        w.lookups.turn(!off);
        assert_eq!(w.illustrate("Other Gem", &Net { offline: true, ..net(&[]) }), 1);
        assert_ne!(w.files()["99p.png"], before);
        assert!(!off || !w.wants("Other Gem"));
    }
}

// ---- icons

fn png_icon(width: u32, colour: [u8; 4]) -> Vec<u8> {
    encoded(&RgbaImage::from_pixel(width, width, Rgba(colour)).into(), ImageFormat::Png)
}

/// The older form of an icon: a bitmap without its file header, as high again for the mask.
fn bitmap_icon(width: u32, [r, g, b]: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in [40, width, width * 2, 1 | 32 << 16, 0, width * width * 4, 0, 0, 0, 0] {
        out.extend_from_slice(&u32::to_le_bytes(v));
    }
    out.extend((0..width * width).flat_map(|_| [b, g, r, 255]));
    out.extend(vec![0; (width.div_ceil(32) * 4 * width) as usize]);
    out
}

#[test]
fn the_programs_own_icon_comes_first() {
    let mut w = World::with_key();
    let exe = w.dir.path().join("Games/Ox/ox.exe");
    let program =
        FakeExe::gui().icon(16, 32, &bitmap_icon(16, [9, 9, 9])).icon(64, 32, &png_icon(64, [0, 0, 200, 255]));
    write(&exe, program.build()).unwrap();
    w.exe = Some(exe);
    w.illustrate("Hidden Gem", &net(&ALL));
    let icon = image::load_from_memory(&w.files()["99_icon.png"]).unwrap().into_rgba8();
    assert_eq!((icon.dimensions(), icon.get_pixel(5, 5).0), ((64, 64), [0, 0, 200, 255]));
}

#[test]
fn icons_of_every_kind_are_read_and_bad_ones_passed_over() {
    let dir = tempfile::tempdir().unwrap();
    let exe = dir.path().join("a.exe");
    let read = |program: FakeExe| {
        write(&exe, program.build()).unwrap();
        inside::icon(&exe).map(|i| image::load_from_memory(&i).unwrap().into_rgba8())
    };
    let old = bitmap_icon(32, [10, 20, 30]);
    let icon = read(FakeExe::gui().icon(32, 32, &old)).unwrap();
    assert_eq!((icon.dimensions(), icon.get_pixel(3, 3).0), ((32, 32), [10, 20, 30, 255]));
    let (nothing, cut) = (png_icon(64, [5, 5, 5, 0]), png_icon(64, [1, 2, 3, 255])[..40].to_vec());
    let icon = read(FakeExe::gui().icon(0, 32, &cut).icon(64, 32, &nothing).icon(32, 32, &old)).unwrap();
    assert_eq!(icon.dimensions(), (32, 32), "a damaged and an empty one do not count");
    assert!(read(FakeExe::gui().icon(0, 32, b"junk")).is_none());
    assert!(read(FakeExe::gui()).is_none());
    assert!(inside::icon(dir.path()).is_none() && inside::icon(&dir.path().join("gone.exe")).is_none());
}

#[test]
fn a_banner_and_an_icon_can_be_painted_for_any_title() {
    for title in ["", "Ox", "!!!", "東方紅魔郷", &"Very Long ".repeat(40)] {
        for (kind, size) in [(Kind::Hero, (1920, 620)), (Kind::Icon, (256, 256))] {
            let p = image::load_from_memory(&painted::picture(title, kind).unwrap()).unwrap().into_rgb8();
            assert_eq!(p.dimensions(), size, "{title}");
            if kind == Kind::Hero {
                // Steam writes the title on it in white.
                assert!(p.pixels().all(|p| p.0.iter().map(|c| u32::from(*c)).sum::<u32>() < 540));
            }
        }
    }
}
