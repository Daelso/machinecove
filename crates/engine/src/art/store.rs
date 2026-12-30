//! Games in Steam's own store, which needs no key.

use super::Kind;
use crate::web::Download;
use crate::{Error, Result};
use machinecove_core::title::same_game;
use serde::Deserialize;

const SEARCH: &str = "https://api.steampowered.com/IStoreQueryService/SearchSuggestions/v1/?input_json=";
const ITEMS: &str = "https://api.steampowered.com/IStoreBrowseService/GetItems/v1/?input_json=";
const PICTURES: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";
/// How many are listed, and how many of those count when MachineCove decides by itself.
const LISTED: usize = 20;
const TRUSTED: usize = 8;

/// A game to choose from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub app_id: u32,
    pub name: String,
    /// The address of a small cover.
    pub cover: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Found {
    pub games: Vec<Game>,
    /// The one MachineCove takes by itself.
    pub automatic: Option<u32>,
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
    fn small_cover(&self) -> Option<String> {
        let a = &self.assets;
        address(&a.asset_url_format, a.library_capsule.as_ref().or(a.library_capsule_2x.as_ref())?)
    }

    fn addresses(self) -> Vec<(Kind, String)> {
        let a = self.assets;
        let mut all: Vec<(Kind, String)> = [
            (Kind::Cover, a.library_capsule_2x.or(a.library_capsule)),
            (Kind::Wide, a.header_2x.or(a.header)),
            (Kind::Hero, a.library_hero_2x.or(a.library_hero)),
        ]
        .into_iter()
        .filter_map(|(kind, file)| Some((kind, address(&a.asset_url_format, &file?)?)))
        .collect();
        // The store does not list logos, but most games have one here.
        if !all.is_empty() && self.appid != 0 {
            all.push((Kind::Logo, format!("{PICTURES}steam/apps/{}/logo.png", self.appid)));
        }
        all
    }
}

fn address(format: &str, file: &str) -> Option<String> {
    let path = format.replace("${FILENAME}", file);
    let plain = |c: char| c.is_ascii_alphanumeric() || "/._-?=".contains(c);
    let safe = path.contains(file) && path.chars().all(plain) && !path.contains("..");
    safe.then(|| format!("{PICTURES}{path}"))
}

/// The games in the store with a name like this one.
pub fn search(title: &str, web: &dyn Download) -> Result<Found> {
    let mut items = ask(title, web)?;
    let automatic = pick(&items, title).and_then(|at| items.get(at)).map(|i| i.appid).filter(|id| *id != 0);
    items.retain(|i| i.kind == 0 && i.appid != 0);
    let games = items.into_iter().map(|i| Game { app_id: i.appid, cover: i.small_cover(), name: i.name });
    Ok(Found { games: games.collect(), automatic })
}

/// Where the pictures of the game with this title are, if it is clear which one that is.
pub(super) fn addresses(title: &str, web: &dyn Download) -> Result<Vec<(Kind, String)>> {
    let mut items = ask(title, web)?;
    Ok(pick(&items, title).map(|at| items.swap_remove(at).addresses()).unwrap_or_default())
}

/// Where the pictures of this very game are.
pub(super) fn addresses_of(app_id: u32, web: &dyn Download) -> Result<Vec<(Kind, String)>> {
    let query = serde_json::json!({
        "ids": [{ "appid": app_id }],
        "context": { "language": "english", "country_code": "US" },
        "data_request": { "include_assets": true },
    });
    let item = items(ITEMS, &query, web)?.into_iter().find(|i| i.appid == app_id);
    Ok(item.map(Item::addresses).unwrap_or_default())
}

fn ask(title: &str, web: &dyn Download) -> Result<Vec<Item>> {
    let query = serde_json::json!({
        "context": { "language": "english", "country_code": "US" },
        "search_term": title,
        "max_results": LISTED,
        "data_request": { "include_assets": true },
    });
    items(SEARCH, &query, web)
}

fn items(address: &str, query: &serde_json::Value, web: &dyn Download) -> Result<Vec<Item>> {
    let answer = web.get(&format!("{address}{}", escape(&query.to_string())), 1024 * 1024)?.unwrap_or_default();
    read(&answer)
}

fn read(answer: &[u8]) -> Result<Vec<Item>> {
    let answer: Answer =
        serde_json::from_slice(answer).map_err(|e| Error::new(format!("Steam's store gave an odd answer: {e}")))?;
    Ok(answer.response.store_items)
}

/// The store's entry for this title, if it is clear which one that is.
fn pick(items: &[Item], title: &str) -> Option<usize> {
    let games = || items.iter().enumerate().take(TRUSTED).filter(|(_, i)| i.kind == 0);
    // A wrong cover is worse than none. Without the same title, a longer name such as "The Final Cut"
    // edition counts only if no other game in the store could be meant.
    games().find(|(_, i)| same_game(&i.name, title)).map(|(at, _)| at).or_else(|| {
        let mut longer = games().filter(|(_, i)| continues(&i.name, title));
        longer.next().filter(|_| longer.next().is_none()).map(|(at, _)| at)
    })
}

/// Whether a store name is this title followed by a subtitle or an edition.
fn continues(name: &str, title: &str) -> bool {
    [":", " - ", " – ", " — ", " ("]
        .iter()
        .flat_map(|mark| name.match_indices(mark))
        .any(|(at, _)| name.get(..at).is_some_and(|start| same_game(start, title)))
}

pub(super) fn escape(text: &str) -> String {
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
        let mut all = read(answer.as_bytes()).unwrap();
        let all = all.swap_remove(pick(&all, title)?).addresses();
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
        assert!(read(br#"{"response":{}}"#).unwrap().is_empty());
        assert!(read(b"<html>").is_err());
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
