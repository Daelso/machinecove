//! Finds covers in Steam's own store. Needs no key.

use crate::update::Download;
use crate::{Error, Result};
use machinecove_core::title::same_game;
use serde::Deserialize;

const SEARCH: &str = "https://api.steampowered.com/IStoreQueryService/SearchSuggestions/v1/?input_json=";
const PICTURES: &str = "https://shared.akamai.steamstatic.com/store_item_assets/";
const LARGEST: u64 = 20 * 1024 * 1024;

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
}

/// The upright cover of the game with this title, as JPEG or PNG. `None` if the store has none.
pub fn cover(title: &str, web: &dyn Download) -> Result<Option<Vec<u8>>> {
    let query = serde_json::json!({
        "context": { "language": "english", "country_code": "US" },
        "search_term": title,
        "max_results": 8,
        "data_request": { "include_assets": true },
    });
    let answer = web.get(&format!("{SEARCH}{}", escape(&query.to_string())), 1024 * 1024)?;
    match cover_address(&answer, title)? {
        Some(address) => web.get(&address, LARGEST).map(Some),
        None => Ok(None),
    }
}

fn cover_address(answer: &[u8], title: &str) -> Result<Option<String>> {
    let answer: Answer =
        serde_json::from_slice(answer).map_err(|e| Error::new(format!("Steam's store gave an odd answer: {e}")))?;
    let mut games: Vec<Item> = answer.response.store_items.into_iter().filter(|i| i.kind == 0).collect();
    // A wrong cover is worse than none. Without the same title, a longer name such as "The Final Cut"
    // edition counts only if no other game in the store could be meant.
    let found = match games.iter().position(|i| same_game(&i.name, title)) {
        Some(at) => Some(games.swap_remove(at)),
        None => {
            games.retain(|i| continues(&i.name, title));
            if games.len() == 1 { games.pop() } else { None }
        }
    };
    Ok(found.and_then(|item| {
        let file = item.assets.library_capsule_2x.or(item.assets.library_capsule)?;
        let path = item.assets.asset_url_format.replace("${FILENAME}", &file);
        let plain = |c: char| c.is_ascii_alphanumeric() || "/._-?=".contains(c);
        (path.contains(&file) && path.chars().all(plain) && !path.contains("..")).then(|| format!("{PICTURES}{path}"))
    }))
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
        cover_address(format!(r#"{{"response":{{"store_items":[{}]}}}}"#, items.join(",")).as_bytes(), title).unwrap()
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
        assert_eq!(cover_address(br#"{"response":{}}"#, "Darkwood").unwrap(), None);
        assert!(cover_address(b"<html>", "Darkwood").is_err());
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
