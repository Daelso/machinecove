//! Pictures for games: found in Steam's own store without a key, or painted.

pub mod painted;

use crate::steam::Steam;
use crate::web::Download;
use crate::{Error, Result, files};
use machinecove_core::title::same_game;
use serde::Deserialize;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const SEARCH: &str = "https://api.steampowered.com/IStoreQueryService/SearchSuggestions/v1/?input_json=";
const PICTURES: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";
const LARGEST: u64 = 20 * 1024 * 1024;
/// A game the store does not know may appear there later.
const ASK_AGAIN: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const UNKNOWN: &str = "unknown";

/// The four places where Steam shows a picture of a game.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Upright, in the library.
    Cover,
    /// On its side, for a game played recently.
    Wide,
    /// Behind the top of the game's page.
    Hero,
    /// On top of the hero.
    Logo,
}

impl Kind {
    const ALL: [Self; 4] = [Self::Cover, Self::Wide, Self::Hero, Self::Logo];

    /// What Steam puts after the app ID in the file's name.
    fn suffix(self) -> &'static str {
        match self {
            Self::Cover => "p",
            Self::Wide => "",
            Self::Hero => "_hero",
            Self::Logo => "_logo",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Wide => "wide",
            Self::Hero => "hero",
            Self::Logo => "logo",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub kind: Kind,
    pub bytes: Vec<u8>,
}

#[derive(Deserialize)]
struct Answer {
    response: Response,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    store_items: Vec<Item>,
}

#[derive(Deserialize)]
struct Item {
    /// 0 is a game. Others are demos, soundtracks and extras.
    #[serde(default, rename = "type")]
    kind: u32,
    #[serde(default)]
    appid: u32,
    #[serde(default)]
    name: String,
    #[serde(default)]
    assets: Assets,
}

#[derive(Deserialize, Default)]
struct Assets {
    #[serde(default)]
    asset_url_format: String,
    library_capsule_2x: Option<String>,
    library_capsule: Option<String>,
    header_2x: Option<String>,
    header: Option<String>,
    library_hero_2x: Option<String>,
    library_hero: Option<String>,
}

impl Item {
    fn addresses(self) -> Vec<(Kind, String)> {
        let a = self.assets;
        let mut all: Vec<(Kind, String)> = [
            (Kind::Cover, a.library_capsule_2x.or(a.library_capsule)),
            (Kind::Wide, a.header_2x.or(a.header)),
            (Kind::Hero, a.library_hero_2x.or(a.library_hero)),
        ]
        .into_iter()
        .filter_map(|(kind, file)| {
            let file = file?;
            let path = a.asset_url_format.replace("${FILENAME}", &file);
            let plain = |c: char| c.is_ascii_alphanumeric() || "/._-?=".contains(c);
            let safe = path.contains(&file) && path.chars().all(plain) && !path.contains("..");
            safe.then(|| (kind, format!("{PICTURES}{path}")))
        })
        .collect();
        // The store does not list logos, but most games have one here.
        if !all.is_empty() && self.appid != 0 {
            all.push((Kind::Logo, format!("{PICTURES}steam/apps/{}/logo.png", self.appid)));
        }
        all
    }
}

/// Finds pictures and keeps them, so that they load at once and without internet next time.
#[derive(Debug, Clone)]
pub struct Gallery {
    folder: PathBuf,
}

impl Gallery {
    pub fn new(folder: &Path) -> Self {
        Self { folder: folder.to_path_buf() }
    }

    /// Every picture for a title. A game the store does not know gets a painted cover.
    pub fn pictures(&self, title: &str, web: &dyn Download) -> Result<Vec<Picture>> {
        Ok(Self::or_painted(self.from_store(title, web)?, title))
    }

    /// Adds painted covers to a set that has no cover.
    pub fn or_painted(mut found: Vec<Picture>, title: &str) -> Vec<Picture> {
        if !found.iter().any(|p| p.kind == Kind::Cover) {
            found.retain(|p| p.kind != Kind::Wide);
            for kind in [Kind::Cover, Kind::Wide] {
                if let Ok(bytes) = painted::picture(title, kind) {
                    found.push(Picture { kind, bytes });
                }
            }
        }
        found
    }

    /// Only the store's own pictures, or none.
    pub fn from_store(&self, title: &str, web: &dyn Download) -> Result<Vec<Picture>> {
        let folder = self.folder.join(folder_name(title));
        if let Some(kept) = kept(&folder) {
            return Ok(kept);
        }
        let mut found = Vec::new();
        for (kind, address) in search(title, web)? {
            // Without the extra pictures the cover is still good, but a failure means trying again later.
            if let Some(bytes) = web.get(&address, LARGEST)?
                && extension(&bytes).is_some()
            {
                found.push(Picture { kind, bytes });
            }
        }
        self.keep(&folder, &found).map_err(|e| Error::at(&folder, e))?;
        Ok(found)
    }

    fn keep(&self, folder: &Path, found: &[Picture]) -> std::io::Result<()> {
        // Under another name until complete, so an interrupted download is not taken for the whole set.
        let unfinished = folder.with_extension(format!("unfinished-{:?}", std::thread::current().id()));
        let _ = fs::remove_dir_all(&unfinished);
        fs::create_dir_all(&unfinished)?;
        if found.is_empty() {
            fs::write(unfinished.join(UNKNOWN), "")?;
        }
        for p in found {
            fs::write(unfinished.join(p.kind.name()), &p.bytes)?;
        }
        let _ = fs::remove_dir_all(folder);
        fs::rename(&unfinished, folder)
    }
}

fn kept(folder: &Path) -> Option<Vec<Picture>> {
    if let Ok(age) = fs::metadata(folder.join(UNKNOWN)).and_then(|m| m.modified()) {
        return age.elapsed().is_ok_and(|a| a < ASK_AGAIN).then(Vec::new);
    }
    let found: Vec<Picture> = Kind::ALL
        .into_iter()
        .filter_map(|kind| Some(Picture { kind, bytes: fs::read(folder.join(kind.name())).ok()? }))
        .collect();
    (!found.is_empty()).then_some(found)
}

/// Puts pictures where Steam looks for them, and returns the new files. A place that already has a
/// picture keeps it: the user chose that one.
pub fn give(steam: &Steam, user: u32, app_id: u32, pictures: &[Picture]) -> Result<Vec<PathBuf>> {
    let grid = grid(steam, user);
    fs::create_dir_all(&grid).map_err(|e| Error::at(&grid, e))?;
    let mut written = Vec::new();
    for p in pictures {
        let Some(extension) = extension(&p.bytes) else { continue };
        let name = format!("{app_id}{}", p.kind.suffix());
        if existing(&grid, &name).is_none() {
            let path = grid.join(format!("{name}.{extension}"));
            files::replace(&path, &p.bytes)?;
            written.push(path);
        }
    }
    Ok(written)
}

/// The picture Steam shows for a shortcut right now.
pub fn in_steam(steam: &Steam, user: u32, app_id: u32, kind: Kind) -> Option<PathBuf> {
    existing(&grid(steam, user), &format!("{app_id}{}", kind.suffix()))
}

fn grid(steam: &Steam, user: u32) -> PathBuf {
    steam.shortcuts_path(user).with_file_name("grid")
}

/// Also finds a link whose target is missing at the moment, such as one to an SD card.
fn existing(grid: &Path, name: &str) -> Option<PathBuf> {
    ["png", "jpg", "jpeg", "webp", "ico", "tga"]
        .iter()
        .map(|e| grid.join(format!("{name}.{e}")))
        .find(|p| p.symlink_metadata().is_ok())
}

pub(crate) fn extension(bytes: &[u8]) -> Option<&'static str> {
    match image::guess_format(bytes).ok()? {
        image::ImageFormat::Jpeg => Some("jpg"),
        image::ImageFormat::Png => Some("png"),
        _ => None,
    }
}

/// A readable folder name that two different titles never share.
fn folder_name(title: &str) -> String {
    let readable: String = title.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(40).collect();
    format!("{readable}-{:08x}", machinecove_core::appid::calculate("", title))
}

fn search(title: &str, web: &dyn Download) -> Result<Vec<(Kind, String)>> {
    let query = serde_json::json!({
        "context": { "language": "english", "country_code": "US" },
        "search_term": title,
        "max_results": 8,
        "data_request": { "include_assets": true },
    });
    let answer = web.get(&format!("{SEARCH}{}", escape(&query.to_string())), 1024 * 1024)?.unwrap_or_default();
    Ok(pick(&answer, title)?.map(Item::addresses).unwrap_or_default())
}

/// The store's entry for this title, if it is clear which one that is.
fn pick(answer: &[u8], title: &str) -> Result<Option<Item>> {
    let answer: Answer =
        serde_json::from_slice(answer).map_err(|e| Error::new(format!("Steam's store gave an odd answer: {e}")))?;
    let mut games: Vec<Item> = answer.response.store_items.into_iter().filter(|i| i.kind == 0).collect();
    // A wrong cover is worse than none. Without the same title, a longer name such as "The Final Cut"
    // edition counts only if no other game in the store could be meant.
    Ok(match games.iter().position(|i| same_game(&i.name, title)) {
        Some(at) => Some(games.swap_remove(at)),
        None => {
            games.retain(|i| continues(&i.name, title));
            if games.len() == 1 { games.pop() } else { None }
        }
    })
}

/// Whether a store name is this title followed by a subtitle or an edition.
fn continues(name: &str, title: &str) -> bool {
    [":", " - ", " – ", " — ", " ("]
        .iter()
        .flat_map(|mark| name.match_indices(mark))
        .any(|(at, _)| name.get(..at).is_some_and(|start| same_game(start, title)))
}

fn escape(text: &str) -> String {
    text.bytes()
        .map(|b| if b.is_ascii_alphanumeric() { char::from(b).to_string() } else { format!("%{b:02X}") })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: u32, name: &str, format: &str, file: &str) -> String {
        format!(
            r#"{{"type":{kind},"name":"{name}","assets":{{"asset_url_format":"{format}","library_capsule_2x":"{file}"}}}}"#
        )
    }

    fn find(items: &[String], title: &str) -> Option<String> {
        let answer = format!(r#"{{"response":{{"store_items":[{}]}}}}"#, items.join(","));
        let all = pick(answer.as_bytes(), title).unwrap()?.addresses();
        all.into_iter().find(|(kind, _)| *kind == Kind::Cover).map(|(_, address)| address)
    }

    #[test]
    fn only_the_same_game_gives_a_cover() {
        let format = "steam/apps/1/${FILENAME}?t=5";
        let items = [
            item(11, "Darkwood", format, "soundtrack.jpg"),
            item(0, "Darkwood 2", format, "two.jpg"),
            item(0, "Darkwood", format, "ab/one.jpg"),
        ];
        let expected = "https://shared.akamai.steamstatic.com/store_item_assets/steam/apps/1/ab/one.jpg?t=5";
        assert_eq!(find(&items, "Darkwood").as_deref(), Some(expected));
        assert_eq!(find(&items, "Dark"), None);
        assert!(pick(br#"{"response":{}}"#, "Darkwood").unwrap().is_none());
        assert!(pick(b"<html>", "Darkwood").is_err());
    }

    #[test]
    fn a_longer_store_name_counts_when_it_is_the_only_one() {
        let format = "steam/apps/1/${FILENAME}";
        let game = |name: &str| item(0, name, format, "a.jpg");
        for (title, name) in [
            ("Disco Elysium", "Disco Elysium - The Final Cut"),
            ("Sea of Stars", "Sea of Stars: Sunset Edition"),
            ("The Witcher 3", "The Witcher 3: Wild Hunt — Remastered"),
            ("The Witcher 3 Wild Hunt", "The Witcher 3: Wild Hunt — Remastered"),
            ("Dark Souls III", "DARK SOULS™ III"),
        ] {
            assert!(find(&[game("Something Else"), game(name)], title).is_some(), "{title}");
        }
        assert_eq!(find(&[game("Halo: Reach"), game("Halo: Infinite")], "Halo"), None);
        assert_eq!(find(&[game("Darkwood 2")], "Darkwood"), None, "a sequel is another game");
        assert_eq!(find(&[item(4, "Halo: Reach", format, "a.jpg")], "Halo"), None);
    }

    #[test]
    fn an_address_that_leads_elsewhere_is_ignored() {
        for (format, file) in [("steam/../${FILENAME}", "a.jpg"), ("x@evil/${FILENAME}", "a.jpg"), ("steam/x", "a.jpg")]
        {
            assert_eq!(find(&[item(0, "Darkwood", format, file)], "Darkwood"), None, "{format}");
        }
    }

    #[test]
    fn titles_are_escaped_in_the_address() {
        assert_eq!(escape("a&b é"), "a%26b%20%C3%A9");
    }
}
