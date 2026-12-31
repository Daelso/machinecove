//! GOG's notes beside a game, `goggame-<id>.info`.
//!
//! Anybody can write such a file, so it counts only as far as the game's folder agrees with it. Nothing outside the
//! folder is looked at, and no link in it is followed.

use crate::library::GogStart;
use crate::tree::{Tree, What};
use machinecove_core::gog::{Notes, Task, arguments_for_steam, notes, same_in_any_case};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Real ones have a few thousand bytes.
const LARGEST: u64 = 1 << 20;
/// One for the game and one for each DLC.
const MOST: usize = 100;

#[derive(Default)]
pub(crate) struct Gog {
    /// Everything that was understood.
    pub notes: Vec<Notes>,
    /// GOG's name for the game in this folder. Empty if that is not clear.
    pub title: String,
    pub start: Option<GogStart>,
    /// The program needs arguments that cannot be passed on.
    pub is_missing_arguments: bool,
}

pub(crate) fn is_notes(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.starts_with("goggame-") && name.ends_with(".info")
}

/// Everything GOG's notes directly in this folder say. Empty also if the folder cannot be read.
pub(crate) fn notes_in(place: &Path) -> Vec<Notes> {
    let names =
        fs::read_dir(place).into_iter().flatten().flatten().filter_map(|entry| entry.file_name().into_string().ok());
    Gog::read(place, names.filter(|name| is_notes(name)).collect()).notes
}

impl Gog {
    /// `names` are the files directly in the game's folder for which [`is_notes`] is true.
    pub fn read(place: &Path, mut names: Vec<String>) -> Self {
        let mut gog = Self::default();
        if names.is_empty() {
            return gog;
        }
        let Ok(tree) = Tree::open(place) else { return gog };
        // The same ones every time, because two scans of one folder have to agree.
        names.sort();
        for found in names.iter().take(MOST).filter_map(|name| read_one(&tree, name)) {
            if !gog.notes.iter().any(|known| known.game_id == found.game_id) {
                gog.notes.push(found);
            }
        }
        let games: Vec<&Notes> = gog.notes.iter().filter(|n| !n.is_addon()).collect();
        let starts: Vec<_> =
            games.iter().filter_map(|n| Some((n.name.clone(), start(&tree, n.main.as_ref()?)?))).collect();
        // With two games in one folder, GOG's word for one of them is not its word for the folder.
        if let [(name, (start, is_missing_arguments))] = starts.as_slice() {
            gog.title = name.clone();
            gog.start = Some(start.clone());
            gog.is_missing_arguments = *is_missing_arguments;
        } else if let [game] = games.as_slice() {
            gog.title = game.name.clone();
        }
        gog
    }
}

fn read_one(tree: &Tree, name: &str) -> Option<Notes> {
    let mut bytes = Vec::new();
    // One byte more than allowed, so that a longer file is seen as one.
    tree.read(name).ok()?.take(LARGEST + 1).read_to_end(&mut bytes).ok()?;
    notes(&bytes)
}

/// How to start the task's program, if it is in this folder, and whether its arguments are missing.
fn start(tree: &Tree, task: &Task) -> Option<(GogStart, bool)> {
    let exe = find(tree, &task.path, What::File)?;
    let start = task
        .start
        .as_ref()
        .and_then(|folder| if folder.is_empty() { Some(PathBuf::new()) } else { find(tree, folder, What::Folder) });
    let arguments = arguments_for_steam(&task.arguments);
    let is_missing_arguments = arguments.is_none();
    Some((GogStart { exe, start, arguments: Some(arguments.unwrap_or_default()) }, is_missing_arguments))
}

/// The path as it is spelled here. Windows does not care about capitals, and so GOG's notes may not either.
fn find(tree: &Tree, path: &str, what: What) -> Option<PathBuf> {
    let mut found = String::new();
    for name in path.split('/') {
        let folder = if found.is_empty() { String::new() } else { format!("{found}/") };
        let exact = format!("{folder}{name}");
        found = if tree.stat(&exact).ok()?.is_some() {
            exact
        } else {
            let wanted = same_in_any_case(name);
            let all = tree.list(&found).ok()?;
            let same = all.iter().find(|entry| same_in_any_case(&entry.name) == wanted)?;
            format!("{folder}{}", same.name)
        };
    }
    (tree.stat(&found).ok()??.what == what).then(|| found.into())
}
