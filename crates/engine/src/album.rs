//! Gives Steam pictures for MachineCove's games, and remembers which ones, so they can be taken back.

use crate::art::{Gallery, Kind, Picture, give, in_steam};
use crate::steam::{Steam, read_or_empty};
use crate::web::Download;
use crate::{Error, Result, files};
use machinecove_core::shortcuts::Shortcuts;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// How many games are looked up at the same time.
const AT_ONCE: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Titled {
    pub app_id: u32,
    pub title: String,
}

/// Pictures that are ready to be placed.
#[derive(Debug, Clone)]
pub struct Set {
    game: Titled,
    pictures: Vec<Picture>,
    painted: bool,
}

impl Set {
    /// Pictures that were chosen rather than looked up.
    pub fn ready(game: Titled, pictures: Vec<Picture>) -> Self {
        Self { game, pictures, painted: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Given {
    file: PathBuf,
    sha256: String,
    app_id: u32,
    user: u32,
    title: String,
    /// Made by MachineCove because the store had none, so a real one may replace it.
    painted: bool,
}

impl Given {
    /// Whether the file is still the one MachineCove put there.
    fn is_ours(&self) -> bool {
        std::fs::read(&self.file).is_ok_and(|bytes| hash(&bytes) == self.sha256)
    }
}

#[derive(Debug, Clone)]
pub struct Album {
    record: PathBuf,
    gallery: Gallery,
}

impl Album {
    /// `data` holds MachineCove's own files; `cache` holds pictures and may be emptied at any time.
    pub fn new(data: &Path, cache: &Path) -> Self {
        Self { record: data.join("pictures.json"), gallery: Gallery::new(cache) }
    }

    pub fn gallery(&self) -> &Gallery {
        &self.gallery
    }

    fn load(&self) -> Result<Vec<Given>> {
        let bytes = read_or_empty(&self.record)?;
        if bytes.is_empty() {
            return Ok(Vec::new());
        }
        serde_json::from_slice(&bytes)
            .map_err(|e| Error::at(&self.record, format!("the list of pictures is damaged: {e}")))
    }

    fn save(&self, given: &[Given]) -> Result<()> {
        let bytes = serde_json::to_vec_pretty(given).map_err(|e| Error::new(e.to_string()))?;
        files::replace(&self.record, &bytes)
    }

    /// The games that have no cover in Steam yet, or one that no longer fits.
    pub fn wanting(&self, steam: &Steam, user: u32, games: &[Titled]) -> Vec<Titled> {
        let given = self.load().unwrap_or_default();
        let wants = |game: &&Titled| {
            let Some(cover) = in_steam(steam, user, game.app_id, Kind::Cover) else { return true };
            given.iter().any(|g| g.file == cover && (g.painted || g.title != game.title) && g.is_ours())
        };
        games.iter().filter(wants).cloned().collect()
    }

    /// Finds pictures for the games that want them. `step` is called after each one.
    pub fn gather(
        &self,
        steam: &Steam,
        user: u32,
        games: &[Titled],
        web: &(dyn Download + Sync),
        step: &(dyn Fn() + Sync),
    ) -> Vec<Set> {
        let wanting = self.wanting(steam, user, games);
        let (next, offline, found) = (AtomicUsize::new(0), AtomicBool::new(false), Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for _ in 0..AT_ONCE.min(wanting.len()) {
                scope.spawn(|| {
                    while let Some(game) = wanting.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let set = self.set_for(game, web, &offline);
                        let has_painted_one = in_steam(steam, user, game.app_id, Kind::Cover).is_some() && set.painted;
                        // The same painted cover again would change nothing.
                        let same = has_painted_one && self.painted_for(game).is_some_and(|t| t == game.title);
                        if !same && let Ok(mut found) = found.lock() {
                            found.push(set);
                        }
                        step();
                    }
                });
            }
        });
        found.into_inner().unwrap_or_default()
    }

    fn painted_for(&self, game: &Titled) -> Option<String> {
        self.load().ok()?.into_iter().find(|g| g.app_id == game.app_id && g.painted).map(|g| g.title)
    }

    fn set_for(&self, game: &Titled, web: &dyn Download, offline: &AtomicBool) -> Set {
        // Once the internet has turned out to be missing, only what is already here is used.
        let nothing = Nowhere;
        let web = if offline.load(Ordering::Relaxed) { &nothing } else { web };
        let pictures = self.gallery.from_store(&game.title, web).unwrap_or_else(|_| {
            offline.store(true, Ordering::Relaxed);
            Vec::new()
        });
        let painted = !pictures.iter().any(|p| p.kind == Kind::Cover);
        Set { game: game.clone(), pictures: Gallery::or_painted(pictures, &game.title), painted }
    }

    /// Puts pictures where Steam looks for them, and returns how many games got new ones.
    pub fn place(&self, steam: &Steam, user: u32, sets: &[Set]) -> Result<usize> {
        let mut given = self.load()?;
        let mut count = 0;
        for set in sets {
            let earlier = |g: &Given| g.app_id == set.game.app_id && g.user == user;
            for old in given.iter().filter(|g| earlier(g) && g.is_ours()) {
                files::put_back(&old.file, None)?;
            }
            given.retain(|g| !earlier(g));
            let new = give(steam, user, set.game.app_id, &set.pictures)?;
            count += usize::from(!new.is_empty());
            for file in new {
                let sha256 = hash(&files::read(&file)?.unwrap_or_default());
                given.push(Given {
                    file,
                    sha256,
                    app_id: set.game.app_id,
                    user,
                    title: set.game.title.clone(),
                    painted: set.painted,
                });
            }
            self.save(&given)?;
        }
        Ok(count)
    }

    /// Takes back the pictures of games that are no longer in Steam.
    pub fn tidy(&self, steam: &Steam, user: u32) -> Result<()> {
        let given = self.load()?;
        let list = steam.shortcuts_path(user);
        let shortcuts = Shortcuts::parse(&read_or_empty(&list)?).map_err(|e| Error::at(&list, e))?;
        let (keep, gone): (Vec<Given>, Vec<Given>) =
            given.into_iter().partition(|g| g.user != user || shortcuts.find(g.app_id).is_some());
        if gone.is_empty() {
            return Ok(());
        }
        for old in gone.iter().filter(|g| g.is_ours()) {
            files::put_back(&old.file, None)?;
        }
        self.save(&keep)
    }
}

/// Stands in for the internet when there is none.
struct Nowhere;

impl Download for Nowhere {
    fn get(&self, _: &str, _: u64) -> Result<Option<Vec<u8>>> {
        Err(Error::new("there is no internet connection"))
    }
}

fn hash(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}
