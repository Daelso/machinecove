//! GOG's installers in the list of games: which files are asked, what is said about each, and how they belong to each
//! other and to the games that are there.

use crate::installs::read::{Refusal, Refused, Setup, read_or_notes};
use crate::noted::Noted;
use crate::scan::{Found, ScanOptions, ScanResult, name_of};
use machinecove_core::detect::{Detection, Verdict};
use machinecove_core::gog::{Notes, shown, tidy_name};
use machinecove_core::pe;
use machinecove_core::title::{Source, Title, clean_folder_name};
use std::collections::BTreeSet;
use std::fmt;
use std::fs::File;
use std::path::{Path, PathBuf};

/// What can be done with an installer of GOG. As text, it is the line on its tile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// It can be installed, together with these DLC. The unusable ones are only named. So is what is `coming`: other
    /// installers that are not ready, and that could be DLC for it.
    Ready { setup: Setup, addons: Vec<Setup>, unusable: Vec<Unusable>, coming: Vec<String> },
    /// It cannot be used, or not yet.
    No(Refusal),
    /// Another version of its game is in the folder `installed`. Which one is only known if MachineCove installed it.
    Update { setup: Setup, addons: Vec<Setup>, installed: PathBuf, version: Option<String> },
    /// A DLC whose game cannot be installed along with it. The game's name is only known if it is installed.
    AddonAlone { setup: Setup, game: Option<String> },
    /// A DLC whose game's installer is not ready yet, or could be one that is not.
    AddonEarly { setup: Setup },
}

/// A DLC whose installer cannot be used, although it is known which game it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unusable {
    pub exe: PathBuf,
    pub title: String,
    pub refusal: Refusal,
}

impl Offer {
    pub fn setup(&self) -> Option<&Setup> {
        match self {
            Self::Ready { setup, .. } | Self::Update { setup, .. } | Self::AddonAlone { setup, .. } => Some(setup),
            Self::AddonEarly { setup } => Some(setup),
            Self::No(_) => None,
        }
    }

    /// The DLC that belong to the installer's game and have no tile of their own.
    pub fn addons(&self) -> &[Setup] {
        match self {
            Self::Ready { addons, .. } | Self::Update { addons, .. } => addons,
            Self::No(_) | Self::AddonAlone { .. } | Self::AddonEarly { .. } => &[],
        }
    }
}

impl fmt::Display for Offer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Ready { setup, .. } if setup.version.is_empty() => f.write_str("Ready to install"),
            Self::Ready { setup, .. } => write!(f, "Ready to install, version {}", setup.version),
            Self::No(refusal) => refusal.fmt(f),
            Self::Update { setup, .. } => write!(f, "Another version of {} is installed", setup.title),
            Self::AddonAlone { game, .. } => {
                write!(f, "This adds to {}. MachineCove cannot do that yet", game.as_deref().unwrap_or("another game"))
            }
            Self::AddonEarly { .. } => {
                f.write_str("This is DLC. It goes in together with its game, once that game's installer is ready")
            }
        }
    }
}

/// Something in a games folder that gets no tile, and why. Only `scan --explain` tells of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    pub place: PathBuf,
    pub title: String,
    pub text: String,
}

/// One installer for the list, or `None` if this program is not one of GOG's.
pub(crate) fn installer(exe: &Path, options: &ScanOptions) -> Option<Found> {
    let own_name = name_in(exe)?;
    let (title, offer, notes) = match read_or_notes(exe, options.settle, &options.installers) {
        Ok(setup) => {
            let title = setup.title.clone();
            (title, Offer::Ready { setup, addons: Vec::new(), unusable: Vec::new(), coming: Vec::new() }, None)
        }
        Err(Refused { why: Refusal::NotGog, .. }) => return None,
        Err(Refused { why, notes }) => (own_name, Offer::No(why), notes),
    };
    let verdict = match offer {
        // Then the window looks again by itself.
        Offer::No(Refusal::Copying) => Verdict::StillCopying(name_of(exe)),
        _ => Verdict::NeedsInstalling,
    };
    Some(Found {
        place: exe.to_path_buf(),
        title: Title { text: title, source: Source::Gog, doubt: None },
        detection: Detection { verdict, ranked: Vec::new() },
        // It is nothing that Steam could start, and no shortcut to it belongs to a game.
        exe: None,
        exe_size: 0,
        product: None,
        programs: Vec::new(),
        // So that the game of a DLC is known.
        gog: notes.map(|notes| *notes).into_iter().collect(),
        by_gog: None,
        installer: Some(offer),
        arriving: Vec::new(),
        install: None,
    })
}

/// The name that a program gives itself, if it says that it is an installer from GOG.
///
/// This looks only at its version details, which costs next to nothing. Reading an installer can take a while, and
/// other programs are not worth it.
pub(crate) fn name_in(exe: &Path) -> Option<String> {
    let about = pe::read(&mut File::open(exe).ok()?).ok()?;
    let is_from_gog = about.string("CompanyName")?.trim().eq_ignore_ascii_case("GOG.com");
    let is_installer = about.string("Comments")?.to_ascii_lowercase().contains("inno setup");
    let name = tidy_name(about.string("ProductName").unwrap_or_default());
    let file = || clean_folder_name(&exe.file_stem().unwrap_or_default().to_string_lossy());
    (is_from_gog && is_installer).then(|| if name.is_empty() { file() } else { name })
}

/// Compares the installers with each other and with the games. Needs all folders at once, because a DLC or the game
/// may lie in another one.
pub(crate) fn relate(results: &mut [ScanResult], noted: &Noted) {
    let installed = Installed::among(results);
    for ScanResult { games, asides, .. } in &mut *results {
        games.retain_mut(|found| {
            let Some(Offer::Ready { setup, addons, .. }) = &found.installer else { return true };
            match installed.find(setup).filter(|_| !is_addon(setup)) {
                None => {}
                Some(there) if there.is_same => {
                    asides.push(aside(setup, there.place));
                    return false;
                }
                Some(there) => {
                    let (setup, addons) = (setup.clone(), addons.clone());
                    let version = noted.version(there.place, &setup.id);
                    found.installer = Some(Offer::Update { setup, addons, installed: there.place.into(), version });
                }
            }
            true
        });
    }

    let offers = || results.iter().flat_map(|r| &r.games).filter_map(|found| found.installer.as_ref());
    let setups = || offers().filter_map(Offer::setup);
    let games: BTreeSet<String> = setups().filter(|s| !is_addon(s)).map(|s| s.id.clone()).collect();
    let mut seen = BTreeSet::new();
    // Games folders may overlap.
    let addons: Vec<Setup> = setups().filter(|s| is_addon(s) && seen.insert(s.exe.clone())).cloned().collect();

    // Only the page of a game that can be installed names its DLC.
    let is_ready = |id: &String| {
        offers().any(|offer| matches!(offer, Offer::Ready { setup, .. } if !is_addon(setup) && setup.id == *id))
    };
    let mut unusable: Vec<(String, Unusable)> = Vec::new();
    for found in results.iter().flat_map(|r| &r.games) {
        if let Some((root, one)) = unusable_addon(found).filter(|(root, _)| is_ready(root))
            && !unusable.iter().any(|(_, other)| other.exe == one.exe)
        {
            unusable.push((root, one));
        }
    }

    let unready = unready(results);
    // Those that say what they are have a place of their own: on the page of their game, or as a game.
    let unknown: BTreeSet<&(PathBuf, String)> =
        unready.iter().filter(|(_, notes)| notes.is_none()).map(|(one, _)| one).collect();
    for ScanResult { games: list, asides, .. } in results {
        list.retain_mut(|found| {
            if unusable.iter().any(|(_, one)| one.exe == found.place) {
                return false;
            }
            if let Some(Offer::Ready { setup, unusable: own, coming, .. }) = &mut found.installer {
                own.extend(unusable.iter().filter(|(root, _)| *root == setup.id).map(|(_, one)| one.clone()));
                coming.extend(unknown.iter().map(|(_, title)| title.clone()));
            }
            let Some(Offer::Ready { setup, addons: own, .. } | Offer::Update { setup, addons: own, .. }) =
                &mut found.installer
            else {
                return true;
            };
            if !is_addon(setup) {
                own.extend(addons.iter().filter(|addon| root(addon) == Some(&setup.id)).cloned());
                return true;
            }
            if root(setup).is_some_and(|root| games.contains(root)) {
                return false;
            }
            if let Some(there) = installed.find(setup).filter(|there| there.is_same) {
                asides.push(aside(setup, there.place));
                return false;
            }
            let could_be_its_game =
                |notes: &Option<Notes>| notes.as_ref().is_none_or(|notes| Some(&notes.game_id) == root(setup));
            let is_early = root(setup).is_some_and(|root| !installed.has(root))
                && unready.iter().any(|(_, notes)| could_be_its_game(notes));
            let (setup, game) = (setup.clone(), root(setup).and_then(|root| installed.name(root)));
            found.installer =
                Some(if is_early { Offer::AddonEarly { setup } } else { Offer::AddonAlone { setup, game } });
            true
        });
    }
}

/// The installers that are still being copied or lack a part, by file and name, with GOG's notes if they can be read.
fn unready(results: &[ScanResult]) -> Vec<((PathBuf, String), Option<Notes>)> {
    let mut all = Vec::new();
    for found in results.iter().flat_map(|r| &r.games) {
        all.extend(found.arriving.iter().map(|one| ((one.exe.clone(), one.title.clone()), None)));
        if let Some(Offer::No(Refusal::Copying | Refusal::PartMissing(_))) = &found.installer {
            all.push(((found.place.clone(), found.title.text.clone()), found.gog.first().cloned()));
        }
    }
    all
}

/// A DLC whose installer cannot be used, with the number of its game.
fn unusable_addon(found: &Found) -> Option<(String, Unusable)> {
    let Some(Offer::No(refusal)) = &found.installer else { return None };
    let notes = found.gog.iter().find(|notes| notes.is_addon())?;
    let title = if notes.name.is_empty() { found.title.text.clone() } else { notes.name.clone() };
    Some((notes.root_id.clone(), Unusable { exe: found.place.clone(), title, refusal: refusal.clone() }))
}

fn is_addon(setup: &Setup) -> bool {
    setup.notes.as_ref().is_some_and(Notes::is_addon)
}

/// The number of the game that a DLC belongs to.
fn root(setup: &Setup) -> Option<&String> {
    setup.notes.as_ref().map(|notes| &notes.root_id)
}

fn aside(setup: &Setup, installed: &Path) -> Aside {
    let text = format!("is installed already in {}", installed.display());
    Aside { place: setup.exe.clone(), title: setup.title.clone(), text }
}

/// What GOG's notes in the folders of games say is there.
struct Installed(Vec<(Notes, PathBuf)>);

struct There<'a> {
    place: &'a Path,
    /// Whether it is the version that the installer has.
    is_same: bool,
}

impl Installed {
    fn among(results: &[ScanResult]) -> Self {
        let games = results.iter().flat_map(|r| &r.games);
        // Beside nothing but an installer, notes are only a leftover. An interrupted game still needs its installer.
        let games =
            games.filter(|game| !matches!(game.detection.verdict, Verdict::NeedsInstalling | Verdict::Interrupted));
        Self(games.flat_map(|game| game.gog.iter().map(|notes| (notes.clone(), game.place.clone()))).collect())
    }

    /// The same version first, if there are several.
    fn find(&self, setup: &Setup) -> Option<There<'_>> {
        let all = self.0.iter().filter(|(notes, _)| notes.game_id == setup.id);
        // Without a build on either side, nothing says that they differ.
        let all = all.map(|(notes, place)| There { place, is_same: notes.build.as_deref().map(shown) == setup.build });
        all.max_by_key(|there| there.is_same)
    }

    fn has(&self, id: &str) -> bool {
        self.0.iter().any(|(notes, _)| notes.game_id == id)
    }

    fn name(&self, id: &str) -> Option<String> {
        let mut names = self.0.iter().filter(|(notes, _)| notes.game_id == id).map(|(notes, _)| &notes.name);
        names.find(|name| !name.is_empty()).cloned()
    }
}
