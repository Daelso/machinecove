//! Pictures for games: found in Steam's own store without a key, at SteamGridDB with one, in the game's program,
//! picked by the user, or painted.

pub mod griddb;
pub mod inside;
pub mod painted;
pub mod picked;
pub mod store;

use crate::steam::Steam;
use crate::web::{Download, Trouble};
use crate::{Error, Result, files};
use griddb::{GridDb, Which};
use machinecove_core::title::same_game;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

const LARGEST: u64 = 20 * 1024 * 1024;
/// A game the store does not know may appear there later.
const ASK_AGAIN: Duration = Duration::from_secs(14 * 24 * 60 * 60);
const UNKNOWN: &str = "unknown";

/// The five places where Steam shows a picture of a game.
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
    /// Small, in lists. Steam finds this one through the shortcut's own `icon` field.
    Icon,
}

impl Kind {
    pub const ALL: [Self; 5] = [Self::Cover, Self::Wide, Self::Hero, Self::Logo, Self::Icon];

    /// What Steam puts after the app ID in the file's name.
    fn suffix(self) -> &'static str {
        match self {
            Self::Cover => "p",
            Self::Wide => "",
            Self::Hero => "_hero",
            Self::Logo => "_logo",
            Self::Icon => "_icon",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Cover => "cover",
            Self::Wide => "wide",
            Self::Hero => "hero",
            Self::Logo => "logo",
            Self::Icon => "icon",
        }
    }

    /// Which picture of a shortcut this file is.
    pub(crate) fn of(file: &Path, app_id: u32) -> Option<Self> {
        let name = file.file_stem()?.to_str()?;
        Self::ALL.into_iter().find(|kind| name == format!("{app_id}{}", kind.suffix()))
    }
}

/// Which game in Steam's store a game's pictures come from.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Match {
    /// The one with the same title, if that is clear.
    #[default]
    Automatic,
    App(u32),
    /// It is not in the store.
    Nothing,
}

/// Where one of a game's pictures comes from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Pick {
    /// From the store, or painted if the store has none.
    #[default]
    Automatic,
    Painted,
    /// One on the [`picked::Shelf`].
    Picked(String),
}

/// What the user chose for a game's pictures. `None` where nothing was ever chosen.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Look {
    pub store: Option<Match>,
    pub cover: Option<Pick>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub kind: Kind,
    pub bytes: Vec<u8>,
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

    /// Every picture for a title, painted where the store has none.
    pub fn pictures(&self, title: &str, web: &dyn Download) -> Result<Vec<Picture>> {
        Ok(Self::or_painted(self.from_store(title, Match::Automatic, web)?, title))
    }

    /// Paints what is missing from a set. A wide picture only goes with a painted cover, and a missing logo is
    /// fine: Steam writes the title itself.
    pub fn or_painted(mut found: Vec<Picture>, title: &str) -> Vec<Picture> {
        let has = |found: &[Picture], kind| found.iter().any(|p| p.kind == kind);
        let mut missing = vec![Kind::Hero, Kind::Icon];
        if !has(&found, Kind::Cover) {
            found.retain(|p| p.kind != Kind::Wide);
            missing.extend([Kind::Cover, Kind::Wide]);
        }
        missing.retain(|kind| !has(&found, *kind));
        found.extend(missing.into_iter().filter_map(|kind| {
            let bytes = painted::picture(title, kind).ok()?;
            Some(Picture { kind, bytes })
        }));
        found
    }

    /// These kinds of picture from SteamGridDB, or as many as it has. Without a key, only those fetched before.
    pub fn from_griddb(&self, title: &str, game: Match, kinds: &[Kind], db: Option<&GridDb>) -> Fetched {
        let folder = self.folder.join("griddb").join(match game {
            Match::Automatic => folder_name(title),
            Match::App(id) => format!("store-{id}"),
            Match::Nothing => return Fetched::default(),
        });
        let mut out = Fetched::default();
        let mut games: Option<Vec<Which>> = None;
        for kind in kinds {
            let (file, none) = (folder.join(kind.name()), folder.join(format!("no-{}", kind.name())));
            if let Ok(bytes) = fs::read(&file) {
                out.pictures.push(Picture { kind: *kind, bytes });
                continue;
            }
            let Some(db) = db.filter(|_| !is_fresh(&none)) else { continue };
            let mut fetch = || {
                if games.is_none() {
                    games = Some(same_games(title, game, db)?);
                }
                best_of(*kind, games.as_deref().unwrap_or_default(), db)
            };
            // What cannot be stored is only fetched again next time.
            match fetch() {
                Ok(Some(bytes)) => {
                    let _ = files::replace(&file, &bytes);
                    out.pictures.push(Picture { kind: *kind, bytes });
                }
                Ok(None) => drop(files::replace(&none, b"")),
                Err(e) => {
                    out.trouble = Some(e);
                    return out;
                }
            }
        }
        out
    }

    /// Only the store's own pictures, or none.
    pub fn from_store(&self, title: &str, game: Match, web: &dyn Download) -> Result<Vec<Picture>> {
        let folder = match game {
            Match::Automatic => self.folder.join(folder_name(title)),
            Match::App(id) => self.folder.join(format!("store-{id}")),
            Match::Nothing => return Ok(Vec::new()),
        };
        if let Some(kept) = kept(&folder) {
            return Ok(kept);
        }
        let addresses = match game {
            Match::App(id) => store::addresses_of(id, web)?,
            _ => store::addresses(title, web)?,
        };
        let mut found = Vec::new();
        for (kind, address) in addresses {
            // Without the extra pictures the cover is still good, but a failure means trying again later.
            if let Some(bytes) = web.get(&address, LARGEST)?
                && picked::is_sensible(&bytes)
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

/// What SteamGridDB had, and why it stopped if it did.
#[derive(Debug, Default)]
pub struct Fetched {
    pub pictures: Vec<Picture>,
    pub trouble: Option<Trouble>,
}

/// The game at SteamGridDB: by its number in the store if it has one, then by a title that is clearly the same.
fn same_games(title: &str, game: Match, db: &GridDb) -> std::result::Result<Vec<Which>, Trouble> {
    let store = match game {
        Match::App(id) => Some(id),
        _ => store::search(title, db.web).map_err(|e| Trouble::Other(e.to_string()))?.automatic,
    };
    let own = db.games(title)?.into_iter().find(|g| same_game(&g.name, title));
    Ok(store.map(Which::Steam).into_iter().chain(own.map(|g| Which::Own(g.id))).collect())
}

/// The first good picture of this kind, made ready for Steam.
fn best_of(kind: Kind, games: &[Which], db: &GridDb) -> std::result::Result<Option<Vec<u8>>, Trouble> {
    for game in games {
        let Some(url) = db.best(kind, *game)? else { continue };
        let bytes = db.web.get(&url, LARGEST).map_err(|e| Trouble::Other(e.to_string()))?;
        if let Some(good) = bytes.and_then(|b| picked::shaped(&picked::decode(&b).ok()?, kind).ok()) {
            return Ok(Some(good));
        }
    }
    Ok(None)
}

/// Whether this note that there is no picture is still to be believed.
fn is_fresh(note: &Path) -> bool {
    let written = fs::metadata(note).and_then(|m| m.modified());
    written.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < ASK_AGAIN))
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

/// Where a shortcut's icon is, or will be, in full: Steam reads this from its own folder.
pub fn icon_file(steam: &Steam, user: u32, app_id: u32) -> PathBuf {
    let file = grid(steam, user).join(format!("{app_id}{}.png", Kind::Icon.suffix()));
    std::path::absolute(&file).unwrap_or(file)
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
