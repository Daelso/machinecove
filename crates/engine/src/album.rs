//! Gives Steam pictures for MachineCove's games, and remembers which ones, so they can be taken back.

use crate::art::griddb::GridDb;
use crate::art::picked::Shelf;
use crate::art::{Gallery, Kind, Look, Match, Pick, Picture, give, in_steam, inside, painted};
use crate::key::{self, Key};
use crate::steam::{Steam, read_or_empty};
use crate::web::{Download, Lookups, Trouble};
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
    /// The program, which may have an icon inside.
    pub exe: Option<PathBuf>,
}

/// Pictures that are ready to be placed.
#[derive(Debug, Clone)]
pub struct Set {
    game: Titled,
    pictures: Vec<Picture>,
    /// The places that change. One without a new picture becomes empty.
    kinds: Vec<Kind>,
    /// Those that are not painted.
    found: Vec<Kind>,
    stopgap: bool,
    offline: bool,
    /// Something could not be looked up, so a painted picture would be too early.
    unsure: bool,
}

impl Set {
    /// Pictures that were chosen rather than looked up.
    pub fn ready(game: Titled, pictures: Vec<Picture>) -> Self {
        let (kinds, found) = (Kind::ALL.to_vec(), pictures.iter().map(|p| p.kind).collect());
        Self { game, pictures, kinds, found, stopgap: false, offline: false, unsure: false }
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
#[derive(Debug, Clone, PartialEq, Eq)]
struct Needs {
    cover: bool,
    /// Every picture that comes from the store.
    rest: bool,
    /// Places where nothing ever was. One that the user emptied is not among them.
    gaps: Vec<Kind>,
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

/// `online` is whether pictures may be looked for. While they may not, only what can be painted is needed.
fn needs(steam: &Steam, user: u32, game: &Titled, given: &[Given], online: bool) -> Needs {
    let never = |kind: Kind| {
        in_steam(steam, user, game.app_id, kind).is_none()
            && !given.iter().any(|g| g.is_for(user, game.app_id) && g.is_a(kind))
    };
    // Every game can have these two. Others may stay empty, which is no reason to look again.
    let mut gaps = Vec::new();
    if never(Kind::Hero) || never(Kind::Icon) {
        gaps.extend(Kind::ALL.into_iter().filter(|k| *k != Kind::Cover && never(*k)));
    }
    let Some(file) = in_steam(steam, user, game.app_id, Kind::Cover) else {
        return Needs { cover: true, rest: true, gaps };
    };
    let Some(cover) = given.iter().find(|g| g.file == file && g.user == user && g.is_ours()) else {
        // The user set this one in Steam.
        return Needs { cover: false, rest: false, gaps };
    };
    // After "None of these" there is nothing to look for.
    let online = online || game.look.store == Some(Match::Nothing);
    // A stopgap is worth another look, or at least the right title.
    let waits = cover.stopgap && (online || cover.title != game.title);
    let mut mine = given.iter().filter(|g| g.is_for(user, game.app_id) && !g.is_a(Kind::Cover));
    let rest = waits || online && mine.any(|g| !g.same_game(game));
    let pick = game.look.cover.clone().unwrap_or_default();
    let changed = cover.cover.clone().unwrap_or_default() != pick;
    match pick {
        Pick::Automatic => {
            let other = online && !cover.same_game(game);
            Needs { cover: changed || waits || other, rest: rest || other, gaps }
        }
        Pick::Painted => Needs { cover: changed || waits || cover.title != game.title, rest, gaps },
        Pick::Picked(_) => Needs { cover: changed || waits, rest, gaps },
    }
}

/// What has turned out to be out of reach, so that not every game has to find that out again.
struct Reach {
    key: Option<Key>,
    no_internet: AtomicBool,
    no_griddb: AtomicBool,
    /// SteamGridDB does not take the key, which counts as having none.
    refused: AtomicBool,
}

#[derive(Default)]
struct LookedUp {
    pictures: Vec<Picture>,
    offline: bool,
    unsure: bool,
}

#[derive(Debug, Clone)]
pub struct Album {
    record: PathBuf,
    key: PathBuf,
    gallery: Gallery,
    shelf: Shelf,
    lookups: Lookups,
}

impl Album {
    /// `data` holds MachineCove's own files; `cache` holds pictures and may be emptied at any time.
    pub fn new(data: &Path, cache: &Path, lookups: &Lookups) -> Self {
        Self {
            record: data.join("pictures.json"),
            key: key::file(data),
            gallery: Gallery::new(cache),
            shelf: Shelf::new(&data.join("covers")),
            lookups: lookups.clone(),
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
        let found = self.look_up(title, look.store.unwrap_or_default(), &[Kind::Cover], web, &self.reach());
        found.pictures.into_iter().find(|p| p.kind == Kind::Cover).map(|p| p.bytes)
    }

    fn reach(&self) -> Reach {
        let off = || AtomicBool::new(!self.lookups.are_on());
        Reach { key: key::kept_in(&self.key), no_internet: off(), no_griddb: off(), refused: AtomicBool::new(false) }
    }

    /// The store's pictures, and what is missing of the wanted ones from SteamGridDB.
    fn look_up(&self, title: &str, game: Match, wanted: &[Kind], web: &dyn Download, reach: &Reach) -> LookedUp {
        let is = |flag: &AtomicBool| flag.load(Ordering::Relaxed);
        let mut out = LookedUp::default();
        let off = !self.lookups.are_on();
        // Once something has turned out to be out of reach, only what is already here is used.
        let store = if is(&reach.no_internet) { &Nowhere } else { web };
        match self.gallery.from_store(title, game, store) {
            Ok(found) => out.pictures = found,
            Err(_) => {
                reach.no_internet.store(true, Ordering::Relaxed);
                (out.offline, out.unsure) = (true, true);
                if !off {
                    return out;
                }
            }
        }
        let missing: Vec<Kind> =
            wanted.iter().copied().filter(|k| !out.pictures.iter().any(|p| p.kind == *k)).collect();
        if off {
            // No answer will come, so everything that was fetched before counts, however old.
            let kept = self.gallery.from_griddb(title, game, &missing, None).pictures;
            out.unsure |= reach.key.is_some() && game != Match::Nothing && kept.len() < missing.len();
            out.pictures.extend(kept);
            out.offline &= !out.pictures.iter().any(|p| p.kind == Kind::Cover);
            return out;
        }
        let web = if is(&reach.no_griddb) || is(&reach.no_internet) { &Nowhere } else { web };
        let db = reach.key.as_ref().filter(|_| !is(&reach.refused)).map(|key| GridDb { web, key });
        let more = self.gallery.from_griddb(title, game, &missing, db.as_ref());
        out.pictures.extend(more.pictures);
        match more.trouble {
            None => {}
            Some(Trouble::Refused) => reach.refused.store(true, Ordering::Relaxed),
            Some(_) => {
                reach.no_griddb.store(true, Ordering::Relaxed);
                out.unsure = true;
            }
        }
        out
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
        let (given, online) = (self.load().unwrap_or_default(), self.lookups.are_on());
        let wants = |game: &Titled| {
            let needs = needs(steam, user, game, &given, online);
            needs.cover || needs.rest || online && !needs.gaps.is_empty()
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
        let (given, online) = (self.load().unwrap_or_default(), self.lookups.are_on());
        let (next, reach, found) = (AtomicUsize::new(0), self.reach(), Mutex::new(Vec::new()));
        std::thread::scope(|scope| {
            for _ in 0..AT_ONCE.min(wanting.len()) {
                scope.spawn(|| {
                    while let Some(game) = wanting.get(next.fetch_add(1, Ordering::Relaxed)) {
                        let needs = needs(steam, user, game, &given, online);
                        let mut set = self.set_for(game, &needs, web, &reach);
                        if set.unsure && !self.lookups.are_on() {
                            Self::keep_found(&mut set, user, &given);
                        }
                        let now = in_steam(steam, user, game.app_id, Kind::Cover);
                        let now = given.iter().find(|g| Some(&g.file) == now.as_ref() && g.user == user);
                        let picks = |g: &Given| g.cover.clone().unwrap_or_default();
                        let same = |g: &&Given| picks(g) == game.look.cover.clone().unwrap_or_default();
                        if let Some(g) = now.filter(same) {
                            let still = g.stopgap && set.stopgap && g.same_game(game) && g.title == game.title;
                            // Until the store answers, its older pictures are better than painted ones.
                            if (still && set.unsure) || (!g.stopgap && set.offline) {
                                // One that the user chose does not come from the store.
                                let chosen = needs.cover && picks(g) != Pick::Automatic && g.title != game.title;
                                set.kinds.retain(|k| chosen && *k == Kind::Cover);
                                set.pictures.retain(|p| set.kinds.contains(&p.kind));
                            } else if still {
                                // The same stopgap again would change nothing.
                                self.keep_news(&mut set, steam, user, &given);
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

    /// While nothing can be looked up, a picture that was found once does not make way for a painted one.
    fn keep_found(set: &mut Set, user: u32, given: &[Given]) {
        let id = set.game.app_id;
        let (pictures, found) = (&set.pictures, &set.found);
        set.kinds.retain(|kind| {
            let was_found = || given.iter().any(|g| g.is_for(user, id) && g.is_a(*kind) && !g.stopgap);
            let has_new = pictures.iter().any(|p| p.kind == *kind);
            *kind == Kind::Cover || has_new && (found.contains(kind) || !was_found())
        });
        set.pictures.retain(|p| set.kinds.contains(&p.kind));
    }

    /// Leaves only the places that get something they do not have yet. A painted picture replaces nothing.
    fn keep_news(&self, set: &mut Set, steam: &Steam, user: u32, given: &[Given]) {
        let id = set.game.app_id;
        let (pictures, found) = (&set.pictures, &set.found);
        set.kinds.retain(|kind| {
            let Some(new) = pictures.iter().find(|p| p.kind == *kind) else { return false };
            match given.iter().find(|g| g.is_for(user, id) && g.is_a(*kind)) {
                Some(old) => found.contains(kind) && old.is_ours() && old.sha256 != hash(&new.bytes),
                None => in_steam(steam, user, id, *kind).is_none(),
            }
        });
        set.pictures.retain(|p| set.kinds.contains(&p.kind));
    }

    fn set_for(&self, game: &Titled, needs: &Needs, web: &dyn Download, reach: &Reach) -> Set {
        let picked = match &game.look.cover {
            Some(Pick::Painted) => painted::picture(&game.title, Kind::Cover).ok(),
            Some(Pick::Picked(name)) => self.shelf.read(name),
            Some(Pick::Automatic) | None => None,
        };
        let mut set = Set::ready(game.clone(), vec![]);
        set.kinds.clear();
        if needs.rest || !needs.gaps.is_empty() || picked.is_none() {
            let store = game.look.store.unwrap_or_default();
            let icon = game.exe.as_deref().and_then(inside::icon).map(|bytes| Picture { kind: Kind::Icon, bytes });
            let wanted: Vec<Kind> = Kind::ALL.into_iter().filter(|k| *k != Kind::Icon || icon.is_none()).collect();
            let mut looked_up = self.look_up(&game.title, store, &wanted, web, reach);
            looked_up.pictures.extend(icon);
            (set.offline, set.unsure) = (looked_up.offline, looked_up.unsure);
            set.found = looked_up.pictures.iter().map(|p| p.kind).collect();
            let has_cover = picked.is_some() || set.found.contains(&Kind::Cover);
            set.stopgap = set.offline || (!has_cover && (set.unsure || store == Match::Automatic));
            set.pictures = Gallery::or_painted(looked_up.pictures, &game.title);
            // A painted banner would stay, because only a stopgap cover makes MachineCove look again.
            if set.unsure && (!set.stopgap || !(needs.cover || needs.rest)) {
                set.pictures.retain(|p| p.kind == Kind::Cover || set.found.contains(&p.kind));
            }
        }
        if !needs.rest {
            set.kinds.clone_from(&needs.gaps);
        } else if !(set.offline && picked.is_some()) {
            set.kinds = Kind::ALL.to_vec();
        } else if !self.lookups.are_on() {
            // No answer will come, so painted pictures fill the places around a picked cover.
            set.kinds.clone_from(&needs.gaps);
        }
        // Otherwise a picked cover comes alone until the store answers.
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
