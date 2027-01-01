//! Finds out what a picture page has to offer, off the main thread, because it asks the internet and the disk.

use crate::menu::starting_places;
use crate::session::name;
use machinecove_core::title::same_game;
use machinecove_engine::album::{Album, Standing};
use machinecove_engine::art::griddb::{Cover, Game, GridDb, Which};
use machinecove_engine::art::{Match, Pick, store};
use machinecove_engine::key::{Adopted, FILE, Key, Keyring};
use machinecove_engine::web::{Lookups, Trouble, Web};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

/// A folder with more than this many pictures is not a place to look through with a controller.
const MOST_FILES: usize = 400;

#[derive(Debug, Clone)]
pub enum Find {
    /// Whose cover a game has now, and what SteamGridDB has for it.
    Cover {
        title: String,
        store: Match,
        now: Option<PathBuf>,
    },
    /// SteamGridDB's covers for one game, from this page on.
    Grids {
        which: Which,
        page: u32,
    },
    /// Games with a name like this.
    Games(String),
    Files(Option<PathBuf>),
}

#[derive(Debug, Clone)]
pub enum Found {
    Standing {
        theirs: bool,
        pick: Option<Pick>,
    },
    /// A new key was found in the user's text file, and it works.
    NewKey,
    Grids(Grids),
    Store(Result<store::Found, String>),
    GridGames(Vec<Game>),
    /// Folders with the name to show, and pictures.
    Files {
        folders: Vec<(String, PathBuf)>,
        pictures: Vec<PathBuf>,
        note: String,
    },
}

#[derive(Debug, Clone)]
pub enum Grids {
    Covers {
        which: Which,
        page: u32,
        covers: Vec<Cover>,
        more: bool,
    },
    /// With the reason, if there is a file that should have held one.
    NoKey(String),
    Refused,
    /// SteamGridDB has no game that is clearly this one.
    Unclear,
    Failed(String),
}

pub struct Finder {
    send: Sender<(u64, Find)>,
}

impl Finder {
    pub fn start(
        album: Album,
        ring: Keyring,
        lookups: &Lookups,
        done: impl Fn(u64, Found) + Send + Sync + 'static,
    ) -> Self {
        let (send, receive) = channel();
        let receive: Arc<Mutex<Receiver<(u64, Find)>>> = Arc::new(Mutex::new(receive));
        let done = Arc::new(done);
        for _ in 0..2 {
            let (receive, done, desk) = (
                receive.clone(),
                done.clone(),
                Desk { album: album.clone(), ring: ring.clone(), lookups: lookups.clone() },
            );
            std::thread::spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|r| r.recv().ok());
                    let Some((ticket, find)) = next else { return };
                    desk.find(find, &|found| done(ticket, found));
                }
            });
        }
        Self { send }
    }

    pub fn ask(&self, ticket: u64, find: Find) {
        let _ = self.send.send((ticket, find));
    }
}

struct Desk {
    album: Album,
    ring: Keyring,
    lookups: Lookups,
}

impl Desk {
    fn find(&self, find: Find, say: &dyn Fn(Found)) {
        let web = Web::brief(&self.lookups);
        match find {
            Find::Files(at) => say(files(at.as_deref())),
            Find::Cover { title, store, now } => {
                let standing = now.map_or(Standing::Nothing, |file| self.album.standing_of(&file));
                let theirs = standing == Standing::Theirs;
                say(Found::Standing { theirs, pick: if let Standing::Ours(pick) = standing { pick } else { None } });
                if theirs {
                    return;
                }
                say(Found::Grids(match self.key(&web, say) {
                    Ok(key) => covers_for(&title, store, &GridDb { web: &web, key: &key }, &web),
                    Err(why) => Grids::NoKey(why),
                }));
            }
            Find::Grids { which, page } => say(Found::Grids(match self.ring.key() {
                Some(key) => covers(&GridDb { web: &web, key: &key }, which, page),
                None => Grids::NoKey("Needs a key".into()),
            })),
            Find::Games(term) => {
                say(Found::Store(store::search(&term, &web).map_err(|e| plain(&e.to_string()))));
                if let Some(key) = self.ring.key()
                    && let Ok(games) = (GridDb { web: &web, key: &key }).games(&term)
                {
                    say(Found::GridGames(games.into_iter().take(10).collect()));
                }
            }
        }
    }

    /// The key, a new one first. Or why there is none.
    fn key(&self, web: &Web, say: &dyn Fn(Found)) -> Result<Key, String> {
        let mut why = "Needs a key".to_string();
        if self.ring.is_dropped() {
            match self.ring.adopt(web) {
                Ok(Adopted::Yes) => say(Found::NewKey),
                Ok(Adopted::NoFile) => {}
                Ok(Adopted::NotAKey) => why = format!("There is no key in {FILE}"),
                Err(Trouble::Refused) => why = format!("The key in {FILE} does not work"),
                Err(e) => why = plain(&e.to_string()),
            }
        }
        self.ring.key().ok_or(why)
    }
}

/// For a page, instead of a technical reason.
fn plain(why: &str) -> String {
    if why.contains("turned off") {
        return "Looking online is off in the settings".into();
    }
    let offline = why.contains("download failed") || why.contains("OFFLINE");
    if offline { "Cannot be reached right now".into() } else { why.to_string() }
}

fn trouble(e: &Trouble) -> Grids {
    match e {
        Trouble::Refused => Grids::Refused,
        Trouble::Busy => Grids::Failed("Is busy. Try again later".into()),
        Trouble::Other(why) => Grids::Failed(plain(why)),
    }
}

fn covers(db: &GridDb, which: Which, page: u32) -> Grids {
    match db.covers(which, page) {
        Ok(Some(found)) => Grids::Covers { which, page, covers: found.covers, more: found.more },
        Ok(None) => Grids::Covers { which, page, covers: vec![], more: false },
        Err(e) => trouble(&e),
    }
}

/// By the number in Steam's store if there is one, or else by a title that is clearly the same.
fn covers_for(title: &str, store: Match, db: &GridDb, web: &Web) -> Grids {
    let id = match store {
        Match::App(id) => Some(id),
        Match::Automatic => store::search(title, web).ok().and_then(|f| f.automatic),
        Match::Nothing => None,
    };
    if let Some(id) = id {
        match covers(db, Which::Steam(id), 0) {
            Grids::Covers { covers, .. } if covers.is_empty() => {}
            other => return other,
        }
    }
    match db.games(title) {
        Ok(games) => match games.iter().find(|g| same_game(&g.name, title)) {
            Some(game) => covers(db, Which::Own(game.id), 0),
            None => Grids::Unclear,
        },
        Err(e) => trouble(&e),
    }
}

fn files(at: Option<&Path>) -> Found {
    let Some(at) = at else {
        let home = machinecove_engine::here::home().unwrap_or_default();
        let mut places = starting_places();
        places.insert(0, home.join("Pictures"));
        let shown = |p: PathBuf| (if p == home { "Home folder".into() } else { name(&p) }, p);
        let folders = places.into_iter().filter(|p| p.is_dir()).map(shown).collect();
        return Found::Files {
            folders,
            pictures: vec![],
            note: "Copied pictures often land in the home folder".into(),
        };
    };
    let entries = match std::fs::read_dir(at) {
        Ok(entries) => entries,
        Err(_) => {
            let note = "This folder cannot be opened".into();
            return Found::Files { folders: vec![], pictures: vec![], note };
        }
    };
    let (mut folders, mut pictures) = (Vec::new(), Vec::new());
    for path in entries.flatten().map(|e| e.path()).filter(|p| !name(p).starts_with('.')) {
        let ending = path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
        if path.is_dir() {
            folders.push((name(&path), path));
        } else if ["png", "jpg", "jpeg", "webp"].contains(&ending.as_str()) && path.is_file() {
            pictures.push(path);
        }
    }
    folders.sort_by_key(|(name, _)| name.to_lowercase());
    pictures.sort_by_key(|p| name(p).to_lowercase());
    let note = match pictures.len().checked_sub(MOST_FILES) {
        Some(more) if more > 0 => format!("{more} more pictures are not shown"),
        _ => String::new(),
    };
    pictures.truncate(MOST_FILES);
    Found::Files { folders, pictures, note }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_shows_its_pictures_and_folders() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["b.PNG", "a.jpeg", "c.webp", "notes.txt", ".hidden.png"] {
            std::fs::write(dir.path().join(file), "x").unwrap();
        }
        for folder in ["Zoo", "alpha", ".git", "folder.png"] {
            std::fs::create_dir(dir.path().join(folder)).unwrap();
        }
        let Found::Files { folders, pictures, note } = files(Some(dir.path())) else { panic!() };
        assert_eq!(folders.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), ["alpha", "folder.png", "Zoo"]);
        assert_eq!(pictures.iter().map(|p| name(p)).collect::<Vec<_>>(), ["a.jpeg", "b.PNG", "c.webp"]);
        assert_eq!(note, "");
        let Found::Files { note, .. } = files(Some(&dir.path().join("gone"))) else { panic!() };
        assert!(!note.is_empty());
    }

    #[test]
    fn technical_reasons_are_put_plainly() {
        assert_eq!(plain("the download failed: io: timed out"), "Cannot be reached right now");
        assert_eq!(plain("SteamGridDB gave an odd answer"), "SteamGridDB gave an odd answer");
    }
}
