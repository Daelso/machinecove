//! Finds the files that belong to save places, and folders that may be save places.

use super::tree::{Entry, Tree, What};
use super::{Step, WORK_FOLDER, Watch};
use crate::steam::Steam;
use crate::{Error, Result};
use machinecove_core::saves::{Kind, Place, Root};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The folders of a game that exist here, with any links to them resolved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Roots {
    pub proton: Option<PathBuf>,
    pub game: Option<PathBuf>,
}

impl Roots {
    /// `place` is the game's folder, or its program if it has no folder of its own. Then there is no telling what
    /// else lies around it, so that folder is not used.
    pub fn find(steam: &Steam, app_id: u32, place: &Path) -> Self {
        let resolved = |p: &Path| p.canonicalize().ok().filter(|p| p.is_dir());
        Self { proton: resolved(&steam.proton_data(app_id).join("pfx/drive_c")), game: resolved(place) }
    }

    pub fn path(&self, root: Root) -> Option<&Path> {
        match root {
            Root::Proton => self.proton.as_deref(),
            Root::Game => self.game.as_deref(),
        }
    }

    pub fn open(&self) -> Result<Trees> {
        let open = |path: &Option<PathBuf>| {
            path.as_deref().map(|p| Tree::open(p).map_err(|e| Error::at(p, in_words(&e)))).transpose()
        };
        Ok(Trees { proton: open(&self.proton)?, game: open(&self.game)? })
    }
}

/// The same folders, opened.
pub struct Trees {
    proton: Option<Tree>,
    game: Option<Tree>,
}

/// One file that belongs to a save place.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub root: Root,
    pub path: String,
    pub size: u64,
    pub time: SystemTime,
    pub mode: u32,
    pub(crate) device: u64,
    /// Where it is now, if it was moved from its path for a moment.
    pub(crate) elsewhere: Option<String>,
}

impl Item {
    pub(super) fn at(&self) -> &str {
        self.elsewhere.as_deref().unwrap_or(&self.path)
    }
}

/// Everything that belongs to some save places.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Haul {
    pub files: Vec<Item>,
    /// Also the empty ones.
    pub folders: Vec<(Root, String)>,
    /// Links, and other things that are neither file nor folder.
    pub skipped: Vec<(Root, String)>,
}

impl Haul {
    pub fn bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).fold(0, u64::saturating_add)
    }

    pub fn newest(&self) -> Option<SystemTime> {
        self.files.iter().map(|f| f.time).max()
    }
}

/// Folders of a Windows user, or of all users, in which every program makes one of its own.
const SHARED: [&str; 8] = [
    "users/steamuser/AppData/Roaming",
    "users/steamuser/AppData/Local",
    "users/steamuser/AppData/LocalLow",
    "users/steamuser/Documents",
    "users/steamuser/Documents/My Games",
    "users/steamuser/Saved Games",
    "users/Public/Documents",
    "ProgramData",
];

/// What Wine, Proton and Windows itself put there, in small letters.
const NOT_OF_GAMES: [&str; 6] = ["microsoft", "temp", "package cache", "openvr", "my games", "desktop.ini"];

impl Trees {
    pub(super) fn tree(&self, root: Root) -> Option<&Tree> {
        match root {
            Root::Proton => self.proton.as_ref(),
            Root::Game => self.game.as_ref(),
        }
    }

    /// The path of the other folder in this one, if a game was installed inside its Proton data.
    fn inner(&self, root: Root) -> Option<(Root, String)> {
        let other = if root == Root::Proton { Root::Game } else { Root::Proton };
        let path = self.tree(other)?.path().strip_prefix(self.tree(root)?.path()).ok()?.to_str()?;
        Some((other, format!("{path}/"))).filter(|_| !path.is_empty())
    }

    /// Every file in these places, each once.
    pub fn collect(&self, places: &[Place], watch: &dyn Watch) -> Result<Haul> {
        let mut haul = Haul::default();
        for root in [Root::Proton, Root::Game] {
            // What both folders lead to belongs to the inner one.
            let inner = self.inner(root);
            let is_theirs = |path: &str, test: &dyn Fn(&Place, &str) -> bool| {
                let below =
                    inner.as_ref().and_then(|(other, folder)| Some((*other, path.strip_prefix(folder.as_str())?)));
                below.is_some_and(|(other, path)| places.iter().any(|p| p.root == other && test(p, path)))
            };
            let places: Vec<&Place> = places.iter().filter(|p| p.root == root).collect();
            let Some(tree) = self.tree(root).filter(|_| !places.is_empty()) else { continue };
            let mut open = vec![String::new()];
            while let Some(folder) = open.pop() {
                watch.step(Step::Looking)?;
                for entry in list(tree, &folder)? {
                    let path = below(&folder, &entry.name);
                    let any = |test: &dyn Fn(&Place) -> bool| places.iter().any(|p| test(p));
                    let is_wanted = any(&|p| p.covers(&path)) && !is_theirs(&path, &|p, at| p.covers(at));
                    match entry.what {
                        What::File if is_wanted => haul.files.push(Item {
                            root,
                            path,
                            size: entry.size,
                            time: entry.time,
                            mode: entry.mode,
                            device: entry.device,
                            elsewhere: None,
                        }),
                        What::Folder if any(&|p| p.may_hold(&path)) => {
                            if any(&|p| p.has_folder(&path)) && !is_theirs(&path, &|p, at| p.has_folder(at)) {
                                haul.folders.push((root, path.clone()));
                            }
                            open.push(path);
                        }
                        What::Link | What::Other if is_wanted || any(&|p| p.may_hold(&path)) => {
                            haul.skipped.push((root, path));
                        }
                        _ => {}
                    }
                }
            }
        }
        haul.files.sort_by(|a, b| (a.root, &a.path).cmp(&(b.root, &b.path)));
        haul.folders.sort();
        haul.skipped.sort();
        Ok(haul)
    }

    /// The names of the folders in this one, without links.
    pub(super) fn folders(&self, root: Root, path: &str) -> Result<Vec<String>> {
        let Some(tree) = self.tree(root) else { return Ok(Vec::new()) };
        Ok(list(tree, path)?.into_iter().filter(|e| e.what == What::Folder).map(|e| e.name).collect())
    }

    /// Folders in the Proton data that something other than Wine wrote files to.
    pub fn candidates(&self, watch: &dyn Watch) -> Result<Vec<Place>> {
        let Some(tree) = &self.proton else { return Ok(Vec::new()) };
        let place = |path: String, kind| Place { root: Root::Proton, path, kind };
        let mut found = Vec::new();
        for shared in SHARED.iter().flat_map(|path| spellings(tree, path)) {
            let shared = shared.as_str();
            let inside = list(tree, shared)?;
            let mut own = inside.iter().filter(|e| !NOT_OF_GAMES.contains(&e.name.to_lowercase().as_str())).peekable();
            let has_loose = own.clone().any(|e| e.what == What::File);
            for folder in own.by_ref().filter(|e| e.what == What::Folder) {
                let path = below(shared, &folder.name);
                let inside = list(tree, &path)?;
                // A folder with nothing but folders is most likely named after a company.
                let is_company = !inside.is_empty() && inside.iter().all(|e| e.what == What::Folder);
                let places: Vec<String> =
                    if is_company { inside.iter().map(|e| below(&path, &e.name)).collect() } else { vec![path] };
                for path in places {
                    let place = place(path, Kind::Folder);
                    if !self.collect(std::slice::from_ref(&place), watch)?.files.is_empty() {
                        found.push(place);
                    }
                }
            }
            if has_loose {
                found.push(place(shared.into(), Kind::Loose));
            }
        }
        Ok(found)
    }
}

/// The folders with this path here, in capital or small letters. The first program that makes one decides.
fn spellings(tree: &Tree, path: &str) -> Vec<String> {
    path.split('/').fold(vec![String::new()], |above, name| {
        let fits = |e: &Entry| e.what == What::Folder && e.name.eq_ignore_ascii_case(name);
        let inside = |folder: &String| {
            let all = list(tree, folder).unwrap_or_default().into_iter().filter(fits);
            all.map(|e| below(folder, &e.name)).collect::<Vec<_>>()
        };
        above.iter().flat_map(inside).collect()
    })
}

fn list(tree: &Tree, folder: &str) -> Result<Vec<Entry>> {
    let mut all = tree.list(folder).map_err(|e| Error::at(&tree.path().join(folder), in_words(&e)))?;
    all.retain(|e| !e.name.starts_with(WORK_FOLDER));
    Ok(all)
}

pub(super) fn below(folder: &str, name: &str) -> String {
    if folder.is_empty() { name.to_string() } else { format!("{folder}/{name}") }
}

/// What went wrong with a file, for the user.
pub(super) fn in_words(e: &std::io::Error) -> String {
    use std::io::ErrorKind;
    match e.kind() {
        ErrorKind::StorageFull | ErrorKind::QuotaExceeded => "there is no space left".into(),
        ErrorKind::FileTooLarge => "this drive cannot hold a file that large".into(),
        ErrorKind::PermissionDenied => "it may not be read or changed".into(),
        ErrorKind::NotFound => "it is not there".into(),
        ErrorKind::ReadOnlyFilesystem => "this drive cannot be written to".into(),
        _ => e.to_string(),
    }
}
