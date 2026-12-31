//! Covers the user picks: where they may come from, how they are checked, and that they stay.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use image::{DynamicImage, ImageFormat, Rgb, RgbImage, Rgba, RgbaImage};
use machinecove_engine::album::{Album, Standing, Titled};
use machinecove_engine::art::griddb::{GridDb, Which};
use machinecove_engine::art::picked::{self, Shelf};
use machinecove_engine::art::{Kind, Look, Match, Pick, store};
use machinecove_engine::key::{Adopted, Key, Keyring};
use machinecove_engine::settings::Settings;
use machinecove_engine::steam::Steam;
use machinecove_engine::web::{Download, Lookups, Reply, Trouble, Web};
use machinecove_engine::{Error, Result};
use machinecove_testkit::{FakeSteam, ForeignShortcut, RECENT_USER, shortcuts_file};
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::PathBuf;
use std::sync::Mutex;

const PICTURES: &str = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps";
const SECRET: &str = "0123456789abcdef0123456789abcdef";

// ---- pictures

fn encoded(picture: &DynamicImage, format: ImageFormat) -> Vec<u8> {
    let mut out = Cursor::new(vec![]);
    picture.write_to(&mut out, format).unwrap();
    out.into_inner()
}

fn plain(width: u32, height: u32, colour: [u8; 3]) -> DynamicImage {
    RgbImage::from_pixel(width, height, Rgb(colour)).into()
}

fn jpeg(colour: [u8; 3]) -> Vec<u8> {
    encoded(&plain(20, 30, colour), ImageFormat::Jpeg)
}

/// The start of a PNG that claims to be this large, with nothing behind it.
fn boastful_png(width: u32, height: u32) -> Vec<u8> {
    let mut png = encoded(&plain(1, 1, [0; 3]), ImageFormat::Png);
    png[16..20].copy_from_slice(&width.to_be_bytes());
    png[20..24].copy_from_slice(&height.to_be_bytes());
    let sum = crc(&png[12..29]);
    png[29..33].copy_from_slice(&sum.to_be_bytes());
    png
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ u32::from(*b), |c, _| if c & 1 == 1 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 })
    })
}

#[test]
fn a_picked_picture_is_cropped_to_a_cover_and_saved_anew() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::new(dir.path());
    // Red at both sides, blue in the middle.
    let wide =
        RgbImage::from_fn(
            3000,
            1500,
            |x, _| if (900..2100).contains(&x) { Rgb([0, 0, 255]) } else { Rgb([255, 0, 0]) },
        );
    let original = encoded(&wide.into(), ImageFormat::Png);
    let name = shelf.keep(&original).unwrap();
    let kept = shelf.read(&name).unwrap();
    assert_eq!(image::guess_format(&kept).unwrap(), ImageFormat::Jpeg);
    let kept = image::load_from_memory(&kept).unwrap().into_rgb8();
    assert_eq!(kept.dimensions(), (1000, 1500));
    let corner = kept.get_pixel(2, 2);
    assert!(corner[2] > 200 && corner[0] < 60, "the sides are cut off, not the middle: {corner:?}");
}

#[test]
fn a_very_large_picture_is_made_smaller_and_a_see_through_one_stays_so() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::new(dir.path());
    let large = shelf.keep(&encoded(&plain(2400, 3600, [9; 3]), ImageFormat::Jpeg)).unwrap();
    let large = image::load_from_memory(&shelf.read(&large).unwrap()).unwrap();
    assert_eq!((large.width(), large.height()), (1200, 1800));

    let glass = RgbaImage::from_pixel(20, 30, Rgba([1, 2, 3, 100]));
    let name = shelf.keep(&encoded(&glass.into(), ImageFormat::WebP)).unwrap();
    let kept = shelf.read(&name).unwrap();
    assert_eq!(image::guess_format(&kept).unwrap(), ImageFormat::Png);
    assert_eq!(image::load_from_memory(&kept).unwrap().into_rgba8().get_pixel(0, 0)[3], 100);
}

#[test]
fn a_damaged_too_large_or_false_picture_is_refused_and_nothing_is_written() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::new(&dir.path().join("covers"));
    let good = encoded(&plain(400, 600, [50, 90, 10]), ImageFormat::Png);
    let gif = b"GIF89a\x01\x00\x01\x00\x00\x00\x00;".to_vec();
    let endless = vec![0; picked::LARGEST as usize + 1];
    for (what, bytes) in [
        ("empty", vec![]),
        ("a web page", b"<html>".to_vec()),
        ("another format", gif),
        ("cut off", good[..good.len() / 2].to_vec()),
        ("too wide", boastful_png(9000, 10)),
        ("too high", boastful_png(10, 9000)),
        ("too long", endless),
    ] {
        assert!(shelf.keep(&bytes).is_err(), "{what}");
    }
    assert!(!dir.path().join("covers").exists());
}

#[test]
fn only_an_ordinary_file_of_a_sensible_length_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.png");
    fs::write(&file, "x").unwrap();
    assert_eq!(picked::from_file(&file).unwrap(), b"x");
    assert!(picked::from_file(dir.path()).is_err());
    assert!(picked::from_file(std::path::Path::new("/dev/zero")).is_err());
    assert!(picked::from_file(&dir.path().join("gone.png")).is_err());
    fs::File::create(&file).unwrap().set_len(picked::LARGEST + 1).unwrap();
    assert!(picked::from_file(&file).is_err());
}

#[test]
fn the_shelf_reads_and_clears_only_its_own_pictures() {
    let dir = tempfile::tempdir().unwrap();
    let shelf = Shelf::new(&dir.path().join("covers"));
    let (a, b) = (shelf.keep(&jpeg([1, 2, 3])).unwrap(), shelf.keep(&jpeg([200, 2, 3])).unwrap());
    fs::write(dir.path().join("secret"), "x").unwrap();
    fs::write(dir.path().join("covers/note.txt"), "x").unwrap();
    for name in ["../secret", "/etc/hostname", "", ".", "note.txt"] {
        assert_eq!(shelf.read(name), None, "{name}");
    }
    shelf.clear_except(&[b.as_str()]);
    assert!(shelf.read(&a).is_none() && shelf.read(&b).is_some());
    assert!(dir.path().join("covers/note.txt").exists());
}

// ---- addresses

/// Answers each request with the next answer, and hands back what was asked.
fn site(answers: Vec<String>) -> (String, std::thread::JoinHandle<Vec<String>>) {
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}/", server.local_addr().unwrap());
    let thread = std::thread::spawn(move || {
        let answer = |text: String| {
            let (mut c, _) = server.accept().unwrap();
            let mut asked = vec![0; 4096];
            let n = c.read(&mut asked).unwrap();
            c.write_all(text.as_bytes()).unwrap();
            String::from_utf8_lossy(&asked[..n]).into_owned()
        };
        answers.into_iter().map(answer).collect()
    });
    (address, thread)
}

fn status(line: &str, more: &str) -> String {
    format!("HTTP/1.1 {line}\r\nContent-Length: 2\r\nConnection: close\r\n{more}\r\nhi")
}

#[test]
fn pictures_come_only_from_the_known_places() {
    let web = Web::brief(&Lookups::new(true));
    for url in [
        "http://cdn2.steamgriddb.com/grid/a.png",
        "https://example.com/a.png",
        "https://cdn2.steamgriddb.com.example.com/a.png",
        "https://cdn2.steamgriddb.com@example.com/a.png",
        "https://127.0.0.1/a.png",
        "file:///etc/passwd",
    ] {
        let e = web.get(url, 10).unwrap_err();
        assert!(e.to_string().contains("address"), "{url}: {e}");
    }
}

#[test]
fn no_download_starts_while_looking_is_off() {
    let (lookups, key) = (Lookups::new(true), Key::parse(SECRET.as_bytes()).unwrap());
    let web = Web::brief(&lookups);
    lookups.turn(false);
    let why = web.get("https://api.steampowered.com/x", 10).unwrap_err().to_string();
    assert!(why.contains("turned off"), "{why}");
    let Err(Trouble::Other(why)) = web.ask("https://www.steamgriddb.com/x", 10, &key) else { panic!() };
    assert!(why.contains("turned off"), "{why}");
}

#[test]
fn a_redirect_is_not_followed() {
    let (elsewhere, _) = site(vec![]);
    let moved = status("302 Found", &format!("Location: {elsewhere}\r\n"));
    let (here, thread) = site(vec![moved.clone(), moved]);
    let web = Web::only(&[&here]);
    assert!(web.get(&format!("{here}a.png"), 10).is_err());
    assert!(web.ask(&format!("{here}a"), 10, &Key::parse(SECRET.as_bytes()).unwrap()).is_err());
    assert_eq!(thread.join().unwrap().len(), 2);
}

#[test]
fn the_key_goes_along_in_the_header_and_answers_are_told_apart() {
    let answers = ["200 OK", "404 Not Found", "401 Unauthorized", "429 Too Many Requests"];
    let (here, thread) = site(answers.map(|a| status(a, "")).to_vec());
    let web = Web::only(&[&here]);
    let key = Key::parse(SECRET.as_bytes()).unwrap();
    let ask = || web.ask(&format!("{here}api"), 10, &key);
    assert!(matches!(ask(), Ok(Reply::Body(b)) if b == b"hi"));
    assert!(matches!(ask(), Ok(Reply::Missing)));
    assert!(matches!(ask(), Err(Trouble::Refused)));
    assert!(matches!(ask(), Err(Trouble::Busy)));
    let asked = thread.join().unwrap();
    assert!(asked.iter().all(|a| a.to_lowercase().contains(&format!("authorization: bearer {SECRET}"))));
    assert!(asked.iter().all(|a| !a.lines().next().unwrap().contains(SECRET)));
}

// ---- the key

struct Gate(std::result::Result<(), Trouble>, RefCell<Vec<String>>);

impl Download for Gate {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        panic!("without the key")
    }
    fn ask(&self, url: &str, _: u64, _: &Key) -> std::result::Result<Reply, Trouble> {
        self.1.borrow_mut().push(url.into());
        self.0.clone().map(|()| Reply::Body(br#"{"success":true,"data":[]}"#.to_vec()))
    }
}

fn gate(answer: std::result::Result<(), Trouble>) -> Gate {
    Gate(answer, RefCell::new(vec![]))
}

#[test]
fn a_key_file_from_windows_is_taken_in_and_cleared_away() {
    use std::os::unix::fs::PermissionsExt;
    let wide = |s: &str| [0xff, 0xfe].into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let all: [(&str, Vec<u8>); 4] = [
        ("steamgriddb.txt", format!("{SECRET}\r\n").into()),
        ("steamgriddb.txt.txt", format!("\u{feff}  {SECRET}  ").into()),
        ("SteamGridDB.TXT", format!("\"{SECRET}\"").into()),
        ("steamgriddb.txt", wide(&format!("{SECRET}\r\n"))),
    ];
    for (name, contents) in all {
        let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let ring = Keyring::new(data.path(), home.path());
        assert!(ring.key().is_none());
        assert_eq!(ring.adopt(&gate(Ok(()))), Ok(Adopted::NoFile));
        fs::write(home.path().join(name), contents).unwrap();
        assert_eq!(ring.adopt(&gate(Ok(()))), Ok(Adopted::Yes), "{name}");
        assert!(!home.path().join(name).exists());
        assert_eq!(ring.key().unwrap(), Key::parse(SECRET.as_bytes()).unwrap());
        let mode = fs::metadata(data.path().join("steamgriddb.key")).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        ring.forget().unwrap();
        assert!(ring.key().is_none());
    }
}

#[test]
fn a_key_that_does_not_work_stays_where_it_is_and_keeps_the_old_one() {
    let (home, data) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (ring, file) = (Keyring::new(data.path(), home.path()), home.path().join("steamgriddb.txt"));
    let old = "ffffffffffffffffffffffffffffffff";
    fs::write(data.path().join("steamgriddb.key"), old).unwrap();
    fs::write(&file, SECRET).unwrap();
    for trouble in [Trouble::Refused, Trouble::Busy, Trouble::Other("offline".into())] {
        assert_eq!(ring.adopt(&gate(Err(trouble.clone()))), Err(trouble));
        assert!(file.exists());
        assert_eq!(ring.key(), Key::parse(old.as_bytes()));
    }
    for odd in ["", "short", "two words that are not a key", &"a".repeat(5000)] {
        fs::write(&file, odd).unwrap();
        let gate = gate(Ok(()));
        assert_eq!(ring.adopt(&gate), Ok(Adopted::NotAKey), "{odd:.20}");
        assert!(file.exists() && gate.1.borrow().is_empty(), "it must not be sent anywhere");
    }
}

#[test]
fn a_key_never_shows_up_in_words() {
    let key = Key::parse(SECRET.as_bytes()).unwrap();
    assert!(!format!("{key:?}").contains("0123"));
}

// ---- SteamGridDB

/// A pretend SteamGridDB.
#[derive(Default)]
struct Db {
    answers: BTreeMap<&'static str, String>,
    asked: Mutex<Vec<String>>,
}

impl Download for Db {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        panic!("without the key")
    }
    fn ask(&self, url: &str, _: u64, _: &Key) -> std::result::Result<Reply, Trouble> {
        self.asked.lock().unwrap().push(url.into());
        let path = url.strip_prefix("https://www.steamgriddb.com/api/v2/").unwrap().split('?').next().unwrap();
        Ok(self.answers.get(path).map_or(Reply::Missing, |a| Reply::Body(a.clone().into())))
    }
}

fn grid(id: u32, url: &str, thumb: &str) -> String {
    format!(
        r#"{{"id":{id},"score":1,"style":"alternate","url":"{url}","thumb":"{thumb}","tags":[],"author":{{"name":"Ann"}},"language":"en","notes":null}}"#
    )
}

#[test]
fn covers_are_listed_for_a_store_game_page_by_page() {
    let cdn = "https://cdn2.steamgriddb.com";
    let good = grid(1, &format!("{cdn}/grid/a.png"), &format!("{cdn}/thumb/a.jpg"));
    let evil = grid(2, "https://example.com/a.png", &format!("{cdn}/thumb/b.jpg"));
    let odd = grid(3, &format!("{cdn}/grid/c.png"), "javascript:alert(1)");
    let answer = format!(r#"{{"success":true,"page":0,"total":60,"limit":50,"data":[{good},{evil},{odd}]}}"#);
    let db = Db { answers: [("grids/steam/7", answer)].into(), ..Db::default() };
    let key = Key::parse(SECRET.as_bytes()).unwrap();
    let source = GridDb { web: &db, key: &key };
    let page = source.covers(Which::Steam(7), 0).unwrap().unwrap();
    assert_eq!(page.covers.len(), 1, "an address elsewhere is left out");
    assert_eq!(
        (page.covers[0].url.as_str(), page.covers[0].by.as_str()),
        ("https://cdn2.steamgriddb.com/grid/a.png", "Ann")
    );
    assert!(page.more);
    assert!(!source.covers(Which::Steam(7), 1).unwrap().unwrap().more);
    assert!(source.covers(Which::Own(5), 0).unwrap().is_none());
    let asked = db.asked.lock().unwrap();
    for part in ["types=static", "nsfw=false", "humor=false", "epilepsy=false", "page=0", "600x900"] {
        assert!(asked[0].contains(part), "{part}");
    }
    assert!(asked[2].contains("grids/game/5?"));
}

#[test]
fn games_are_found_by_name_and_odd_answers_are_errors() {
    let games = r#"{"success":true,"data":[{"id":5,"name":"Darkwood 2","types":["steam"],"verified":true},{"id":6,"name":"Darkwood","types":[],"verified":true,"release_date":1}]}"#;
    let answers =
        [("search/autocomplete/Dark%20%26%20wood", games.to_string()), ("search/autocomplete/x", "<html>".into())];
    let db = Db { answers: answers.into(), ..Db::default() };
    let key = Key::parse(SECRET.as_bytes()).unwrap();
    let source = GridDb { web: &db, key: &key };
    let found = source.games("Dark & wood").unwrap();
    assert_eq!(found.iter().map(|g| (g.id, g.name.as_str())).collect::<Vec<_>>(), [(5, "Darkwood 2"), (6, "Darkwood")]);
    assert_eq!(source.games("nothing").unwrap(), []);
    assert!(matches!(source.games("x"), Err(Trouble::Other(_))));
}

// ---- the store

/// A pretend store with two games, and pictures that tell them apart.
#[derive(Default)]
struct Shop {
    offline: bool,
    asked: Mutex<Vec<String>>,
}

fn item(id: u32, name: &str) -> String {
    format!(
        r#"{{"type":0,"appid":{id},"name":"{name}","assets":{{"asset_url_format":"steam/apps/{id}/${{FILENAME}}","library_capsule":"small.jpg","library_capsule_2x":"cover.jpg","header":"header.jpg","library_hero":"hero.jpg"}}}}"#
    )
}

impl Download for Shop {
    fn get(&self, url: &str, _: u64) -> Result<Option<Vec<u8>>> {
        self.asked.lock().unwrap().push(url.into());
        if self.offline {
            return Err(Error::new("offline"));
        }
        let list = |items: String| Ok(Some(format!(r#"{{"response":{{"store_items":[{items}]}}}}"#).into_bytes()));
        if url.contains("SearchSuggestions") {
            return list(if url.contains("Darkwood") {
                [item(7, "Darkwood"), item(8, "Lightwood")].join(",")
            } else {
                String::new()
            });
        }
        if url.contains("GetItems") {
            return list(if url.contains("%22appid%22%3A8") {
                item(8, "Lightwood")
            } else {
                r#"{"appid":9,"success":15}"#.into()
            });
        }
        Ok(match url.strip_prefix(PICTURES).unwrap().split('/').nth(1).unwrap() {
            "7" => Some(jpeg([200, 0, 0])),
            "8" => Some(jpeg([0, 200, 0])),
            _ => None,
        })
    }
}

#[test]
fn the_store_lists_games_with_covers_and_says_which_one_is_automatic() {
    let shop = Shop::default();
    let found = store::search("Darkwood", &shop).unwrap();
    let names: Vec<_> = found.games.iter().map(|g| (g.app_id, g.name.as_str())).collect();
    assert_eq!(names, [(7, "Darkwood"), (8, "Lightwood")]);
    assert_eq!(found.automatic, Some(7));
    assert_eq!(found.games[1].cover, Some(format!("{PICTURES}/8/small.jpg")));
    assert_eq!(store::search("Nothing", &shop).unwrap().automatic, None);
}

// ---- choices that stay

struct World {
    dir: tempfile::TempDir,
    steam: Steam,
    grid: PathBuf,
}

/// What the cover in Steam looks like.
#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Red,
    Green,
    Blue,
    Other,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let grid = fake.shortcuts(RECENT_USER).with_file_name("grid");
        Self { steam: Steam::open(&fake.root).unwrap(), grid, dir }
    }

    fn album(&self) -> Album {
        Album::new(self.dir.path(), &self.dir.path().join("cache"), &Lookups::new(true))
    }

    fn game(title: &str, look: &Look) -> Titled {
        Titled { app_id: 99, title: title.into(), look: look.clone(), exe: None }
    }

    fn wants(&self, title: &str, look: &Look) -> bool {
        !self.album().wanting(&self.steam, RECENT_USER, &[Self::game(title, look)]).is_empty()
    }

    fn illustrate(&self, title: &str, look: &Look, shop: &Shop) -> usize {
        let games = [Self::game(title, look)];
        let found = self.album().gather(&self.steam, RECENT_USER, &games, shop, &|| {});
        self.album().place(&self.steam, RECENT_USER, &found).unwrap()
    }

    fn blue(&self) -> Look {
        let name = self.album().shelf().keep(&jpeg([0, 0, 200])).unwrap();
        Look { cover: Some(Pick::Picked(name)), ..Look::default() }
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.grid.join(name)).ok()
    }

    fn seen(&self, kind: &str) -> Option<Seen> {
        let bytes = self.file(&format!("99{kind}.jpg")).or_else(|| self.file(&format!("99{kind}.png")))?;
        let picture = image::load_from_memory(&bytes).unwrap().into_rgb8();
        let p = picture.get_pixel(1, 1);
        Some(match p.0.map(|c| c > 150) {
            [true, false, false] if p[1] < 20 => Seen::Red,
            [false, true, false] => Seen::Green,
            [false, false, true] => Seen::Blue,
            _ => Seen::Other,
        })
    }
}

fn no_choice() -> Look {
    Look::default()
}

#[test]
fn a_picked_cover_changes_only_the_cover_and_stays() {
    let (w, shop) = (World::new(), Shop::default());
    w.illustrate("Darkwood", &no_choice(), &shop);
    assert_eq!((w.seen("p"), w.seen("_hero")), (Some(Seen::Red), Some(Seen::Red)));
    let (hero, asked) = (w.file("99_hero.jpg"), shop.asked.lock().unwrap().len());

    let blue = w.blue();
    assert!(w.wants("Darkwood", &blue));
    assert_eq!(w.illustrate("Darkwood", &blue, &shop), 1);
    assert_eq!((w.seen("p"), w.file("99_hero.jpg")), (Some(Seen::Blue), hero));
    assert_eq!(shop.asked.lock().unwrap().len(), asked, "nothing had to be looked up");

    // A rescan, a new title and a lost note of the choice change nothing about the cover.
    assert_eq!(w.illustrate("Darkwood", &blue, &shop), 0);
    w.illustrate("Darkwood!", &blue, &shop);
    assert_eq!(w.seen("p"), Some(Seen::Blue));
    assert!(!w.wants("Darkwood!", &blue));
    assert_eq!(w.illustrate("Darkwood!", &no_choice(), &shop), 0);
    assert_eq!(w.seen("p"), Some(Seen::Blue));

    // Only a missing cover is put back.
    fs::remove_file(w.grid.join("99p.jpg")).unwrap();
    assert!(w.wants("Darkwood!", &blue));
    w.illustrate("Darkwood!", &blue, &Shop { offline: true, ..Shop::default() });
    assert_eq!(w.seen("p"), Some(Seen::Blue));
}

#[test]
fn there_is_a_way_back_to_automatic_and_to_painted() {
    let (w, shop) = (World::new(), Shop::default());
    w.illustrate("Darkwood", &w.blue(), &shop);
    assert_eq!((w.seen("p"), w.seen("_hero")), (Some(Seen::Blue), Some(Seen::Red)), "the rest is automatic");
    let look = |cover| Look { cover: Some(cover), ..Look::default() };
    w.illustrate("Darkwood", &look(Pick::Painted), &shop);
    assert!(w.file("99p.png").is_some() && w.file("99p.jpg").is_none());
    assert_eq!(w.seen("_hero"), Some(Seen::Red));
    assert!(!w.wants("Darkwood", &look(Pick::Painted)), "a painted cover that was picked is not a stopgap");
    w.illustrate("Darkwood", &look(Pick::Automatic), &shop);
    assert_eq!((w.seen("p"), w.file("99p.png")), (Some(Seen::Red), None));
    assert!(!w.wants("Darkwood", &look(Pick::Automatic)));
}

#[test]
fn another_store_game_changes_every_automatic_picture() {
    let (w, shop) = (World::new(), Shop::default());
    let look = |store| Look { store: Some(store), ..Look::default() };
    w.illustrate("Darkwood", &no_choice(), &shop);
    w.illustrate("Darkwood", &look(Match::App(8)), &shop);
    assert_eq!((w.seen("p"), w.seen("_hero"), w.seen("")), (Some(Seen::Green), Some(Seen::Green), Some(Seen::Green)));
    assert!(!w.wants("Darkwood", &look(Match::App(8))));
    assert_eq!(w.illustrate("Renamed", &look(Match::App(8)), &shop), 0);
    assert_eq!(w.seen("p"), Some(Seen::Green), "the title no longer matters");

    // None of the store's games: everything of that game goes.
    w.illustrate("Darkwood", &look(Match::Nothing), &shop);
    assert_eq!((w.file("99_hero.jpg"), w.seen("_logo"), w.file("99p.jpg")), (None, None, None));
    assert!(w.file("99p.png").is_some() && w.file("99_hero.png").is_some());
    assert!(!w.wants("Darkwood", &look(Match::Nothing)));
    w.illustrate("Darkwood", &look(Match::Automatic), &shop);
    assert_eq!((w.seen("p"), w.seen("_hero")), (Some(Seen::Red), Some(Seen::Red)));

    // With a picked cover, the others still follow the store game.
    let both = Look { store: Some(Match::App(8)), ..w.blue() };
    w.illustrate("Darkwood", &both, &shop);
    assert_eq!((w.seen("p"), w.seen("_hero")), (Some(Seen::Blue), Some(Seen::Green)));
}

#[test]
fn a_store_game_that_cannot_be_fetched_right_now_loses_nothing() {
    let (w, shop) = (World::new(), Shop::default());
    w.illustrate("Darkwood", &w.blue(), &shop);
    let look = Look { store: Some(Match::App(8)), ..w.blue() };
    w.illustrate("Darkwood", &look, &Shop { offline: true, ..Shop::default() });
    assert_eq!((w.seen("p"), w.seen("_hero")), (Some(Seen::Blue), Some(Seen::Red)));
    assert!(w.wants("Darkwood", &look), "it is tried again");
    w.illustrate("Darkwood", &look, &shop);
    assert_eq!(w.seen("_hero"), Some(Seen::Green));
}

#[test]
fn a_cover_set_in_steam_is_never_replaced_by_a_picked_one() {
    let (w, shop) = (World::new(), Shop::default());
    let standing = |w: &World| w.album().standing(&w.steam, RECENT_USER, 99);
    assert_eq!(standing(&w), Standing::Nothing);
    w.illustrate("Darkwood", &no_choice(), &shop);
    assert_eq!(standing(&w), Standing::Ours(None));
    let blue = w.blue();
    w.illustrate("Darkwood", &blue, &shop);
    assert_eq!(standing(&w), Standing::Ours(blue.cover.clone()));

    // The user sets one in Steam, first under the same name and then under another.
    for name in ["99p.jpg", "99p.png"] {
        let _ = fs::remove_file(w.grid.join("99p.jpg"));
        fs::write(w.grid.join(name), "mine").unwrap();
        assert_eq!(standing(&w), Standing::Theirs);
        for look in [no_choice(), w.blue(), Look { cover: Some(Pick::Painted), ..no_choice() }] {
            assert!(!w.wants("Darkwood", &look));
            w.illustrate("Darkwood", &look, &shop);
        }
        assert_eq!(w.file(name).unwrap(), b"mine");
        fs::remove_file(w.grid.join(name)).unwrap();
        w.illustrate("Darkwood", &blue, &shop);
    }
}

#[test]
fn a_picked_cover_leaves_with_its_game_and_comes_back_with_it() {
    let (w, shop) = (World::new(), Shop::default());
    let blue = w.blue();
    w.illustrate("Darkwood", &blue, &shop);
    let list = |ids: &[u32]| {
        let all: Vec<_> = ids.iter().map(|id| ForeignShortcut { app_id: *id, ..Default::default() }).collect();
        fs::write(w.steam.shortcuts_path(RECENT_USER), shortcuts_file(&all)).unwrap();
        w.album().tidy(&w.steam, RECENT_USER).unwrap();
    };
    list(&[99]);
    assert_eq!(w.seen("p"), Some(Seen::Blue));
    fs::write(w.grid.join("55p.png"), "mine").unwrap();
    list(&[]);
    assert_eq!(fs::read_dir(&w.grid).unwrap().count(), 1);
    w.illustrate("Darkwood", &blue, &shop);
    assert_eq!(w.seen("p"), Some(Seen::Blue));
}

#[test]
fn choices_are_kept_and_older_settings_still_load() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("settings.json");
    fs::write(
        &file,
        r#"{"version":1,"folders":["/g"],"choices":{"/g/Ox":{"title":"Ox!","exe":null,"tool":null,"include":true}}}"#,
    )
    .unwrap();
    let mut settings = Settings::load(&file).unwrap();
    let choice = settings.choices.get_mut(std::path::Path::new("/g/Ox")).unwrap();
    assert_eq!((choice.title.as_deref(), &choice.look), (Some("Ox!"), &Look::default()));
    assert!(settings.lookups, "on unless turned off");
    assert!(!settings.delete_installers, "off unless turned on");
    (settings.lookups, settings.delete_installers) = (false, true);
    let choice = settings.choices.get_mut(std::path::Path::new("/g/Ox")).unwrap();
    choice.look = Look { store: Some(Match::App(8)), cover: Some(Pick::Picked("a.jpg".into())) };
    settings.save(&file).unwrap();
    assert_eq!(Settings::load(&file).unwrap(), settings);
}

#[test]
fn an_older_record_of_pictures_still_counts() {
    let (w, shop) = (World::new(), Shop::default());
    w.illustrate("Darkwood", &no_choice(), &shop);
    let record = w.dir.path().join("pictures.json");
    let mut list: serde_json::Value = serde_json::from_slice(&fs::read(&record).unwrap()).unwrap();
    for given in list.as_array_mut().unwrap() {
        let given = given.as_object_mut().unwrap();
        assert!(given.remove("store").is_some() && given.remove("cover").is_some());
    }
    fs::write(&record, list.to_string()).unwrap();
    assert!(!w.wants("Darkwood", &no_choice()));
    assert_eq!(w.album().standing(&w.steam, RECENT_USER, 99), Standing::Ours(None));
    let kinds = [Kind::Cover, Kind::Wide, Kind::Hero, Kind::Logo];
    assert!(kinds.iter().all(|k| machinecove_engine::art::in_steam(&w.steam, RECENT_USER, 99, *k).is_some()));
}
