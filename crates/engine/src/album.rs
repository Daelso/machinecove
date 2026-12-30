//! Gives Steam pictures for MachineCove's games, and remembers which ones, so they can be taken back.

use crate::art::picked::Shelf;
use crate::art::{Gallery, Kind, Look, Match, Pick, Picture, give, in_steam, painted};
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
    pub look: Look,
}

/// Pictures that are ready to be placed.
#[derive(Debug, Clone)]
pub struct Set {
    game: Titled,
    pictures: Vec<Picture>,
    /// The places that change. One without a new picture becomes empty.
    kinds: Vec<Kind>,
    stopgap: bool,
    offline: bool,
}

impl Set {
    /// Pictures that were chosen rather than looked up.
    pub fn ready(game: Titled, pictures: Vec<Picture>) -> Self {
        Self { game, pictures, kinds: Kind::ALL.to_vec(), stopgap: false, offline: false }
    }

    pub fn kinds(&self) -> &[Kind] {
        &self.kinds
    }

    /// Whether some pictures could not be looked up, so that they have to wait.
    pub fn is_offline(&self) -> bool {
        self.offline
    }
}

/// Whose cover Steam shows for a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Standing {
    Nothing,
    /// MachineCove placed it, by this choice of the user if there was one.
    Ours(Option<Pick>),
    /// The user set it in Steam.
    Theirs,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Given {
    file: PathBuf,
    sha256: String,
    app_id: u32,
    user: u32,
    title: String,
    /// Only there because the store had none or could not be reached, so a real one may replace it.
    #[serde(rename = "painted")]
    stopgap: bool,
    #[serde(default)]
    store: Option<Match>,
    #[serde(default)]
    cover: Option<Pick>,
}

impl Given {
    /// Whether the file is still the one MachineCove put there.
    fn is_ours(&self) -> bool {
        std::fs::read(&self.file).is_ok_and(|bytes| hash(&bytes) == self.sha256)
    }

    fn is_for(&self, user: u32, app_id: u32) -> bool {
        self.app_id == app_id && self.user == user
    }

    fn is_a(&self, kind: Kind) -> bool {
        Kind::of(&self.file, self.app_id) == Some(kind)
    }

    /// Whether looking in the store again would find the same pictures.
    fn same_game(&self, game: &Titled) -> bool {
        let store = game.look.store.unwrap_or_default();
        self.store.unwrap_or_default() == store && (matches!(store, Match::App(_)) || self.title == game.title)
    }
}

/// What has to change for a game to look the way it should.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Needs {
    cover: bool,
    /// Every picture that comes from the store.
    rest: bool,
}

/// The game with the choices that were in force when its pictures were placed, where there is no newer choice.
/// Otherwise a game whose folder moved would lose its cover.
fn remembering(game: &Titled, given: &[Given], user: u32) -> Titled {
    let mut game = game.clone();
    let mine = || given.iter().filter(|g| g.is_for(user, game.app_id));
    let cover = game.look.cover.clone().or_else(|| mine().find(|g| g.is_a(Kind::Cover))?.cover.clone());
    let store = game.look.store.or_else(|| mine().find_map(|g| g.store));
    game.look = Look { store, cover };
    game
}

fn needs(steam: &Steam, user: u32, game: &Titled, given: &[Given]) -> Needs {
    let Some(file) = in_steam(steam, user, game.app_id, Kind::Cover) else { return Needs { cover: true, rest: true } };
    let Some(cover) = given.iter().find(|g| g.file == file && g.user == user && g.is_ours()) else {
        // The user set this one in Steam.
        return Needs { cover: false, rest: false };
    };
    let mut mine = given.iter().filter(|g| g.is_for(user, game.app_id) && !g.is_a(Kind::Cover));
    let rest = cover.stopgap || mine.any(|g| !g.same_game(game));
    let pick = game.look.cover.clone().unwrap_or_default();
    let changed = cover.cover.clone().unwrap_or_default() != pick;
    match pick {
        Pick::Automatic => {
            let other = !cover.same_game(game);
            Needs { cover: changed || cover.stopgap || other, rest: rest || other }
        }
        Pick::Painted => Needs { cover: changed || cover.stopgap || cover.title != game.title, rest },
        Pick::Picked(_) => Needs { cover: changed || cover.stopgap, rest },
    }
}

#[derive(Debug, Clone)]
pub struct Album {
    record: PathBuf,
    gallery: Gallery,
    shelf: Shelf,
}

impl Album {
    /// `data` holds MachineCove's own files; `cache` holds pictures and may be emptied at any time.
    pub fn new(data: &Path, cache: &Path) -> Self {
        Self {
            record: data.join("pictures.json"),
            gallery: Gallery::new(cache),
            shelf: Shelf::new(&data.join("covers")),
        }
    }

    pub fn shelf(&self) -> &Shelf {
        &self.shelf
    }

    /// The cover this game gets, for showing it before it is in Steam. `None` if it will be painted.
    pub fn cover(&self, title: &str, look: &Look, web: &dyn Download) -> Option<Vec<u8>> {
        match &look.cover {
            Some(Pick::Painted) => return None,
            Some(Pick::Picked(name)) => {
                if let Some(bytes) = self.shelf.read(name) {
                    return Some(bytes);
                }
            }
            Some(Pick::Automatic) | None => {}
        }
        let found = self.gallery.from_store(title, look.store.unwrap_or_default(), web).ok()?;
        found.into_iter().find(|p| p.kind == Kind::Cover).map(|p| p.bytes)
    }

    pub fn standing(&self, steam: &Steam, user: u32, app_id: u32) -> Standing {
        in_steam(steam, user, app_id, Kind::Cover).map_or(Standing::Nothing, |file| self.standing_of(&file))
    }

    /// The same, for the cover file Steam uses.
    pub fn standing_of(&self, file: &Path) -> Standing {
        let given = self.load().unwrap_or_default().into_iter().find(|g| g.file == file);
        match given.filter(Given::is_ours) {
            Some(g) => Standing::Ours(g.cover.filter(|c| *c != Pick::Automatic)),
            None => Standing::Theirs,
        }
    }

    /// Forgets picked pictures that no choice and no picture in Steam uses any more.
    pub fn clear_shelf<'a>(&self, looks: impl Iterator<Item = &'a Look>) {
        // With a damaged list it is unknown what is still in use.
        let Ok(given) = self.load() else { return };
        let used = looks.filter_map(|l| l.cover.as_ref()).chain(given.iter().filter_map(|g| g.cover.as_ref()));
        let used: Vec<&str> =
            used.filter_map(|c| if let Pick::Picked(name) = c { Some(name.as_str()) } else { None }).collect();
        self.shelf.clear_except(&used);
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

    /// The games that have no cover in Steam yet, or pictures that no longer fit.
    pub fn wanting(&self, steam: &Steam, user: u32, games: &[Titled]) -> Vec<Titled> {
        let given = self.load().unwrap_or_default();
        let wants = |game: &Titled| {
            let needs = needs(steam, user, game, &given);
            needs.cover || needs.rest
        };
        games.iter().map(|g| remembering(g, &given, user)).filter(wants).collect()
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
        let given = self.load().unwrap_or_default();
        let (next, offline, found) = (AtomicUsize::new(0), AtomicBool::new(false), Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for _ in 0..AT_ONCE.min(wanting.len()) {
                scope.spawn(|| {
                    while let Some(game) = wanting.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let needs = needs(steam, user, game, &given);
                        let mut set = self.set_for(game, needs, web, &offline);
                        let now = in_steam(steam, user, game.app_id, Kind::Cover);
                        let now = given.iter().find(|g| Some(&g.file) == now.as_ref() && g.user == user);
                        let picks = |g: &Given| g.cover.clone().unwrap_or_default();
                        let same = |g: &&Given| picks(g) == game.look.cover.clone().unwrap_or_default();
                        if let Some(g) = now.filter(same) {
                            // The same stopgap again would change nothing.
                            if g.stopgap && set.stopgap && g.same_game(game) && g.title == game.title {
                                set.kinds.clear();
                            }
                            // Until the store answers, its older pictures are better than painted ones.
                            if !g.stopgap && set.offline {
                                set.kinds.clear();
                            }
                        }
                        if let Ok(mut found) = found.lock() {
                            found.push(set);
                        }
                        step();
                    }
                });
            }
        });
        found.into_inner().unwrap_or_default()
    }

    fn set_for(&self, game: &Titled, needs: Needs, web: &dyn Download, offline: &AtomicBool) -> Set {
        let picked = match &game.look.cover {
            Some(Pick::Painted) => painted::picture(&game.title, Kind::Cover).ok(),
            Some(Pick::Picked(name)) => self.shelf.read(name),
            Some(Pick::Automatic) | None => None,
        };
        let mut set = Set { game: game.clone(), pictures: vec![], kinds: vec![], stopgap: false, offline: false };
        if needs.rest || picked.is_none() {
            // Once the internet has turned out to be missing, only what is already here is used.
            let nothing = Nowhere;
            let web = if offline.load(Ordering::Relaxed) { &nothing } else { web };
            let store = game.look.store.unwrap_or_default();
            let found = self.gallery.from_store(&game.title, store, web).unwrap_or_else(|_| {
                offline.store(true, Ordering::Relaxed);
                set.offline = true;
                Vec::new()
            });
            let has_cover = found.iter().any(|p| p.kind == Kind::Cover);
            set.stopgap = set.offline || (picked.is_none() && !has_cover && store == Match::Automatic);
            set.pictures = Gallery::or_painted(found, &game.title);
        }
        // Without an answer from the store, a picked cover comes alone.
        if needs.rest && !(set.offline && picked.is_some()) {
            set.kinds = Kind::ALL.to_vec();
        }
        if let Some(bytes) = picked {
            set.pictures.retain(|p| p.kind != Kind::Cover);
            set.pictures.push(Picture { kind: Kind::Cover, bytes });
        }
        if needs.cover && !set.kinds.contains(&Kind::Cover) {
            set.kinds.push(Kind::Cover);
        }
        set.pictures.retain(|p| set.kinds.contains(&p.kind));
        set
    }

    /// Puts pictures where Steam looks for them, and returns how many games got new ones.
    pub fn place(&self, steam: &Steam, user: u32, sets: &[Set]) -> Result<usize> {
        let mut given = self.load()?;
        let mut count = 0;
        for set in sets.iter().filter(|s| !s.kinds.is_empty()) {
            let id = set.game.app_id;
            let makes_way =
                |g: &Given| g.is_for(user, id) && Kind::of(&g.file, id).is_none_or(|k| set.kinds.contains(&k));
            for old in given.iter().filter(|g| makes_way(g) && g.is_ours()) {
                files::put_back(&old.file, None)?;
            }
            given.retain(|g| !makes_way(g));
            let new = give(steam, user, id, &set.pictures)?;
            count += usize::from(!new.is_empty());
            for file in new {
                let sha256 = hash(&files::read(&file)?.unwrap_or_default());
                given.push(Given {
                    file,
                    sha256,
                    app_id: id,
                    user,
                    title: set.game.title.clone(),
                    stopgap: set.stopgap,
                    store: set.game.look.store,
                    cover: set.game.look.cover.clone(),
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
