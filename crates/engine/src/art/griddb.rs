//! Pictures that people made, from SteamGridDB. Needs the user's own key.

use super::Kind;
use crate::key::Key;
use crate::web::{Download, Reply, Trouble};
use serde::Deserialize;
use serde::de::DeserializeOwned;

const API: &str = "https://www.steamgriddb.com/api/v2";
const PICTURES: &str = "https://cdn2.steamgriddb.com/";
/// The most it gives at a time.
const AT_ONCE: u32 = 50;
const LONGEST_LIST: u64 = 4 * 1024 * 1024;

pub struct GridDb<'a> {
    pub web: &'a dyn Download,
    pub key: &'a Key,
}

/// A game, by its number in Steam's store or its own number at SteamGridDB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Which {
    Steam(u32),
    Own(u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Game {
    pub id: u32,
    #[serde(default)]
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cover {
    pub url: String,
    pub thumb: String,
    /// Who made it.
    pub by: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub covers: Vec<Cover>,
    pub more: bool,
}

#[derive(Deserialize)]
struct Answer<T> {
    data: Vec<T>,
    #[serde(default)]
    total: u32,
}

#[derive(Deserialize)]
struct Listed {
    #[serde(default)]
    url: String,
    #[serde(default)]
    thumb: String,
    #[serde(default)]
    author: Author,
}

#[derive(Deserialize, Default)]
struct Author {
    #[serde(default)]
    name: String,
}

impl GridDb<'_> {
    /// Games with a name like this one, best first.
    pub fn games(&self, name: &str) -> Result<Vec<Game>, Trouble> {
        let url = format!("{API}/search/autocomplete/{}", super::store::escape(name));
        Ok(self.list::<Game>(&url)?.map(|a| a.data).unwrap_or_default())
    }

    /// Upright covers that do not move. What its makers marked as adult, a joke or flashing is left out.
    /// `None` if SteamGridDB does not know the game. Pages count from 0.
    pub fn covers(&self, game: Which, page: u32) -> Result<Option<Page>, Trouble> {
        let Some(answer) = self.pictures(Kind::Cover, game, AT_ONCE, page)? else { return Ok(None) };
        let some = !answer.data.is_empty();
        let covers: Vec<Cover> = answer
            .data
            .into_iter()
            .filter(|c| ours(&c.url) && ours(&c.thumb))
            .map(|c| Cover { url: c.url, thumb: c.thumb, by: c.author.name })
            .collect();
        if some && covers.is_empty() {
            return Err(Trouble::Other("SteamGridDB keeps its pictures somewhere MachineCove does not know".into()));
        }
        Ok(Some(Page { covers, more: some && (page + 1).saturating_mul(AT_ONCE) < answer.total }))
    }

    /// The address of the picture that SteamGridDB puts first, if it has one of this kind.
    pub fn best(&self, kind: Kind, game: Which) -> Result<Option<String>, Trouble> {
        let answer = self.pictures(kind, game, 10, 0)?;
        Ok(answer.and_then(|a| a.data.into_iter().map(|p| p.url).find(|url| ours(url))))
    }

    fn pictures(&self, kind: Kind, game: Which, most: u32, page: u32) -> Result<Option<Answer<Listed>>, Trouble> {
        let game = match game {
            Which::Steam(id) => format!("steam/{id}"),
            Which::Own(id) => format!("game/{id}"),
        };
        let (list, only) = match kind {
            Kind::Cover => ("grids", "dimensions=600x900,660x930,342x482&mimes=image/png,image/jpeg,image/webp"),
            Kind::Wide => ("grids", "dimensions=920x430,460x215&mimes=image/png,image/jpeg,image/webp"),
            Kind::Hero => ("heroes", "mimes=image/png,image/jpeg,image/webp"),
            Kind::Logo => ("logos", "mimes=image/png,image/webp"),
            Kind::Icon => ("icons", "mimes=image/png"),
        };
        self.list(&format!(
            "{API}/{list}/{game}?{only}&types=static&nsfw=false&humor=false&epilepsy=false&limit={most}&page={page}"
        ))
    }

    fn list<T: DeserializeOwned>(&self, url: &str) -> Result<Option<Answer<T>>, Trouble> {
        match self.web.ask(url, LONGEST_LIST, self.key)? {
            Reply::Missing => Ok(None),
            Reply::Body(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|_| Trouble::Other("SteamGridDB gave an odd answer".into())),
        }
    }
}

/// Whether an address in an answer leads to SteamGridDB's own pictures.
fn ours(url: &str) -> bool {
    url.starts_with(PICTURES) && url.chars().all(|c| c.is_ascii_alphanumeric() || ":/._-?=%".contains(c))
}
