#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_engine::album::{Album, Titled};
use machinecove_engine::art::{Gallery, Kind, Look, give, painted};
use machinecove_engine::steam::Steam;
use machinecove_engine::web::{Download, Lookups};
use machinecove_engine::{Error, Result};
use machinecove_testkit::{FakeSteam, ForeignShortcut, RECENT_USER, shortcuts_file};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;

const STORE: &str = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps";

/// A pretend store with one game, Darkwood.
#[derive(Default)]
struct Shop {
    files: HashMap<String, Vec<u8>>,
    asked: Mutex<Vec<String>>,
    offline: bool,
}

impl Download for Shop {
    fn get(&self, url: &str, _: u64) -> Result<Option<Vec<u8>>> {
        self.asked.lock().unwrap().push(url.into());
        if self.offline {
            return Err(Error::new("offline"));
        }
        if url.contains("SearchSuggestions") {
            let item = r#"{"response":{"store_items":[{"type":0,"appid":7,"name":"Darkwood","assets":{"asset_url_format":"steam/apps/7/${FILENAME}?t=1","library_capsule_2x":"h/cover.jpg","header":"h/header.jpg","library_hero_2x":"h/hero.jpg"}}]}}"#;
            return Ok(Some(item.into()));
        }
        Ok(self.files.get(url).cloned())
    }
}

fn picture(png: bool) -> Vec<u8> {
    let mut out = std::io::Cursor::new(vec![]);
    let format = if png { image::ImageFormat::Png } else { image::ImageFormat::Jpeg };
    image::RgbImage::new(4, 6).write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn shop() -> Shop {
    let mut files = HashMap::new();
    for name in ["cover", "header", "hero"] {
        files.insert(format!("{STORE}/7/h/{name}.jpg?t=1"), picture(false));
    }
    files.insert(format!("{STORE}/7/logo.png"), picture(true));
    Shop { files, ..Shop::default() }
}

/// Everything from the store, and a painted icon.
const COMPLETE: [&str; 5] = ["99.jpg", "99_hero.jpg", "99_icon.png", "99_logo.png", "99p.jpg"];

struct World {
    dir: tempfile::TempDir,
    steam: Steam,
    grid: PathBuf,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let grid = fake.shortcuts(RECENT_USER).with_file_name("grid");
        Self { steam: Steam::open(&fake.root).unwrap(), grid, dir }
    }

    fn gallery(&self) -> Gallery {
        Gallery::new(&self.dir.path().join("cache"))
    }

    fn album(&self) -> Album {
        Album::new(self.dir.path(), &self.dir.path().join("cache"), &Lookups::new(true))
    }

    /// Finds and places the pictures for shortcut 99.
    fn illustrate(&self, title: &str, shop: &Shop) -> usize {
        let games = [Titled { app_id: 99, title: title.into(), look: Look::default(), exe: None }];
        let found = self.album().gather(&self.steam, RECENT_USER, &games, shop, &|| {});
        self.album().place(&self.steam, RECENT_USER, &found).unwrap()
    }

    fn list_in_steam(&self, ids: &[u32]) {
        let all: Vec<ForeignShortcut> =
            ids.iter().map(|id| ForeignShortcut { app_id: *id, name: "x".into(), ..Default::default() }).collect();
        fs::write(self.steam.shortcuts_path(RECENT_USER), shortcuts_file(&all)).unwrap();
    }

    fn files(&self) -> BTreeMap<String, Vec<u8>> {
        let entries = fs::read_dir(&self.grid).into_iter().flatten().flatten();
        entries.map(|e| (e.file_name().into_string().unwrap(), fs::read(e.path()).unwrap())).collect()
    }
}

#[test]
fn a_game_in_the_store_gets_all_its_pictures_and_an_icon() {
    let w = World::new();
    let set = w.gallery().pictures("Darkwood", &shop()).unwrap();
    let written = give(&w.steam, RECENT_USER, 99, &set).unwrap();
    assert_eq!(written.len(), 5);
    assert_eq!(w.files().keys().collect::<Vec<_>>(), COMPLETE);
}

#[test]
fn pictures_the_user_chose_are_never_replaced() {
    let w = World::new();
    fs::create_dir_all(&w.grid).unwrap();
    fs::write(w.grid.join("99p.png"), "mine").unwrap();
    // A link that leads nowhere right now is still the user's.
    std::os::unix::fs::symlink("/nowhere", w.grid.join("99_hero.png")).unwrap();
    let set = w.gallery().pictures("Darkwood", &shop()).unwrap();
    let written = give(&w.steam, RECENT_USER, 99, &set).unwrap();
    assert_eq!(written.len(), 3);
    assert_eq!(fs::read(w.grid.join("99p.png")).unwrap(), b"mine");
    assert!(!w.grid.join("99p.jpg").exists() && !w.grid.join("99_hero.jpg").exists());
    assert_eq!(give(&w.steam, RECENT_USER, 99, &set).unwrap(), Vec::<PathBuf>::new());
}

#[test]
fn a_game_the_store_does_not_know_gets_a_painted_cover() {
    let w = World::new();
    let set = w.gallery().pictures("Bob's Homemade Game", &shop()).unwrap();
    let kinds: Vec<Kind> = set.iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [Kind::Hero, Kind::Icon, Kind::Cover, Kind::Wide]);
    let cover = image::load_from_memory(&set[2].bytes).unwrap();
    assert_eq!((cover.width(), cover.height()), (600, 900));
}

#[test]
fn the_store_is_asked_once_and_the_answer_is_kept() {
    let w = World::new();
    let shop = shop();
    let first = w.gallery().pictures("Darkwood", &shop).unwrap();
    w.gallery().pictures("Unknown Thing", &shop).unwrap();
    let asked = shop.asked.lock().unwrap().len();
    assert_eq!(w.gallery().pictures("Darkwood", &shop).unwrap(), first);
    w.gallery().pictures("Unknown Thing", &shop).unwrap();
    assert_eq!(shop.asked.lock().unwrap().len(), asked);
}

#[test]
fn without_internet_nothing_is_kept_so_it_is_tried_again() {
    let w = World::new();
    assert!(w.gallery().pictures("Darkwood", &Shop { offline: true, ..shop() }).is_err());
    assert_eq!(w.gallery().pictures("Darkwood", &shop()).unwrap().len(), 5);
}

#[test]
fn a_file_that_is_not_a_picture_is_not_used() {
    let w = World::new();
    let mut shop = shop();
    shop.files.insert(format!("{STORE}/7/h/hero.jpg?t=1"), b"<html>".to_vec());
    // One that claims to be 40000 pixels wide.
    let mut huge = picture(true);
    huge[16..20].copy_from_slice(&40_000_u32.to_be_bytes());
    shop.files.insert(format!("{STORE}/7/logo.png"), huge);
    let set = w.gallery().pictures("Darkwood", &shop).unwrap();
    let kinds: Vec<Kind> = set.iter().map(|p| p.kind).collect();
    assert_eq!(kinds, [Kind::Cover, Kind::Wide, Kind::Hero, Kind::Icon]);
    assert_eq!(set[2].bytes, painted::picture("Darkwood", Kind::Hero).unwrap());
}

#[test]
fn painted_covers_work_for_any_title() {
    for title in ["", "Ox", "東方紅魔郷", "Counterrevolutionaries", &"Very Long ".repeat(40)] {
        for (kind, size) in [(Kind::Cover, (600, 900)), (Kind::Wide, (920, 430))] {
            let p = image::load_from_memory(&painted::picture(title, kind).unwrap()).unwrap();
            assert_eq!((p.width(), p.height()), size, "{title}");
        }
    }
}

#[test]
fn pictures_go_away_with_their_shortcut_but_only_ours() {
    let w = World::new();
    w.list_in_steam(&[99]);
    assert_eq!(w.illustrate("Darkwood", &shop()), 1);
    w.album().tidy(&w.steam, RECENT_USER).unwrap();
    assert_eq!(w.files().len(), 5, "the game is still in Steam");
    // The user replaces one of them, and has one for another game.
    fs::write(w.grid.join("99_hero.jpg"), "mine").unwrap();
    fs::write(w.grid.join("55p.png"), "mine").unwrap();
    w.list_in_steam(&[]);
    w.album().tidy(&w.steam, RECENT_USER).unwrap();
    assert_eq!(w.files().keys().collect::<Vec<_>>(), ["55p.png", "99_hero.jpg"]);
}

#[test]
fn a_painted_cover_makes_way_once_the_store_answers() {
    let w = World::new();
    assert_eq!(w.illustrate("Darkwood", &Shop { offline: true, ..shop() }), 1);
    assert_eq!(w.files().keys().collect::<Vec<_>>(), ["99.png", "99_hero.png", "99_icon.png", "99p.png"]);
    assert_eq!(w.illustrate("Darkwood", &shop()), 1);
    assert_eq!(w.files().keys().collect::<Vec<_>>(), COMPLETE);
    assert_eq!(w.illustrate("Darkwood", &shop()), 0, "nothing is left to do");
}

#[test]
fn a_corrected_title_gets_new_pictures_unless_the_user_chose_their_own() {
    let w = World::new();
    w.illustrate("Drkwood", &shop());
    assert_eq!(w.illustrate("Darkwood", &shop()), 1);
    assert_eq!(w.files().len(), 5);

    let w = World::new();
    w.illustrate("Drkwood", &shop());
    fs::write(w.grid.join("99p.png"), "mine").unwrap();
    w.illustrate("Darkwood", &shop());
    assert_eq!(w.files()["99p.png"], b"mine");
    assert!(!w.files().contains_key("99p.jpg"));
}

#[test]
fn without_internet_the_store_is_not_asked_again_and_again() {
    let w = World::new();
    let shop = Shop { offline: true, ..shop() };
    let games: Vec<Titled> =
        (0..50).map(|i| Titled { app_id: i, title: format!("Game {i}"), look: Look::default(), exe: None }).collect();
    let found = w.album().gather(&w.steam, RECENT_USER, &games, &shop, &|| {});
    assert_eq!(found.len(), 50);
    assert!(shop.asked.lock().unwrap().len() <= 8);
}
