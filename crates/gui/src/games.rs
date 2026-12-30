//! What the trial shows: the games in a folder, and everything that is already in Steam.

use crate::covers::{self, Source};
use machinecove_core::detect::Verdict;
use machinecove_core::shortcuts::Shortcuts;
use machinecove_engine::Result;
use machinecove_engine::scan::{ScanOptions, scan};
use machinecove_engine::steam::Steam;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Game {
    pub title: String,
    pub about: String,
    pub source: Option<Source>,
    pub waiting: bool,
    pub ticked: bool,
}

/// The trial treats every game in the folders as not added yet, so there is something to add.
pub fn load(folders: &[PathBuf], home: &Path, cache: &Path) -> Result<Vec<Game>> {
    let mut games = Vec::new();
    let mut programs = Vec::new();
    for result in scan(folders, &ScanOptions { settle: Duration::from_secs(60) }) {
        for found in result.games {
            let Some(exe) = found.exe else { continue };
            let sure = found.detection.verdict == Verdict::Sure;
            let file = exe.file_name().unwrap_or_default().to_string_lossy().into_owned();
            programs.push(format!("\"{}\"", exe.display()));
            games.push(Game {
                about: if sure {
                    format!("Starts {file} with Proton Experimental")
                } else {
                    format!("Check this one: {file} is only a guess")
                },
                source: Some(Source::Store { title: found.title.text.clone(), cache: cache.into() }),
                title: found.title.text,
                waiting: true,
                ticked: sure,
            });
        }
    }
    if let Some(steam) = Steam::find(home).into_iter().next()
        && let Some(user) = steam.users()?.first()
    {
        let list = steam.shortcuts_path(user.id);
        let grid = list.with_file_name("grid");
        let bytes = std::fs::read(&list).unwrap_or_default();
        for s in Shortcuts::parse(&bytes).map(|s| s.list()).unwrap_or_default() {
            if programs.contains(&s.exe) {
                continue;
            }
            games.push(Game {
                title: s.name,
                about: "Already in Steam".into(),
                source: covers::in_steam(&grid, s.app_id).map(Source::File),
                waiting: false,
                ticked: false,
            });
        }
    }
    Ok(games)
}

/// Made-up shelves for trying the screen on a computer without games.
pub fn demo(count: usize, cache: &Path) -> Vec<Game> {
    let real = [
        "Darkwood",
        "FINAL FANTASY RESONANCE",
        "Celeste",
        "Hades",
        "Hollow Knight",
        "Stardew Valley",
        "Outer Wilds",
        "Disco Elysium",
        "Subnautica",
        "Dredge",
        "Return of the Obra Dinn",
        "Sea of Stars",
        "Inside",
        "Tunic",
    ];
    let plain = [
        "Moon Quest Deluxe Edition",
        "Tiny Farm",
        "Bob's Café",
        "Star Harbour",
        "東方紅魔郷",
        "The Lighthouse Keeper's Daughter",
        "Ox",
        "Counterrevolutionaries",
        "A Very Long Title That Somebody Thought Was a Good Idea at the Time",
    ];
    (0..count)
        .map(|i| {
            let picture = i % 3 != 2;
            let names: &[&str] = if picture { &real } else { &plain };
            let title = names.get(if picture { i - i / 3 } else { i / 3 } % names.len()).copied().unwrap_or_default();
            let waiting = i < 5;
            Game {
                title: title.into(),
                about: if waiting { "Starts game.exe with Proton Experimental" } else { "Already in Steam" }.into(),
                source: picture.then(|| Source::Store { title: title.into(), cache: cache.into() }),
                waiting,
                ticked: waiting && i != 3,
            }
        })
        .collect()
}
