//! The files GOG puts beside a game: `goggame-<id>.info`, and for some games `goggame-<id>.script`. Both are JSON.

use super::safe_path;
use crate::names::is_unsafe_to_show;
use serde::Deserialize;

/// Real ones have a few thousand bytes.
const LARGEST: usize = 1 << 20;
const LONGEST_NAME: usize = 200;

/// What GOG says about a game or a DLC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notes {
    /// Tidied for a title. May be empty.
    pub name: String,
    pub game_id: String,
    /// The game that a DLC belongs to. A game names itself.
    pub root_id: String,
    pub build: Option<String>,
    /// The program that GOG starts. `None` also if it is not a program in the game's folder.
    pub main: Option<Task>,
}

impl Notes {
    pub fn is_addon(&self) -> bool {
        self.game_id != self.root_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Task {
    /// Below the game's folder, and safe. Whether it exists is not known here.
    pub path: String,
    /// The folder to start in, below the game's folder. Empty is the game's folder itself. `None` is the program's own.
    pub start: Option<String>,
    /// As Windows takes them. [`super::arguments_for_steam`] changes them for Steam.
    pub arguments: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawNotes {
    name: Option<String>,
    game_id: String,
    root_game_id: String,
    build_id: Option<String>,
    #[serde(default)]
    play_tasks: Vec<RawTask>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RawTask {
    #[serde(rename = "type")]
    kind: Option<String>,
    is_primary: Option<bool>,
    path: Option<String>,
    working_dir: Option<String>,
    arguments: Option<String>,
}

/// Reads `goggame-<id>.info`. `None` if it is damaged.
pub fn notes(bytes: &[u8]) -> Option<Notes> {
    let raw: RawNotes = read(bytes)?;
    if !is_id(&raw.game_id) || !is_id(&raw.root_game_id) {
        return None;
    }
    let primary = raw.play_tasks.into_iter().find(|task| task.is_primary == Some(true));
    Some(Notes {
        name: tidy_name(&raw.name.unwrap_or_default()),
        game_id: raw.game_id,
        root_id: raw.root_game_id,
        build: raw.build_id.filter(|build| !build.is_empty()),
        main: primary.and_then(program),
    })
}

fn read<'a, T: Deserialize<'a>>(bytes: &'a [u8]) -> Option<T> {
    if bytes.len() > LARGEST {
        return None;
    }
    // Some programs put a mark in front that says how the text is stored.
    serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).ok()
}

fn is_id(text: &str) -> bool {
    (1..=20).contains(&text.len()) && text.chars().all(|c| c.is_ascii_digit())
}

/// A name for a title: without marks such as "®", with single spaces, safe to show and not too long.
pub fn tidy_name(raw: &str) -> String {
    let kept = raw.chars().filter(|c| !matches!(c, '®' | '™' | '©'));
    let text: String = kept.map(|c| if is_unsafe_to_show(c) { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    text.chars().take(LONGEST_NAME).collect::<String>().trim_end().into()
}

fn program(task: RawTask) -> Option<Task> {
    if task.kind.as_deref() != Some("FileTask") {
        return None;
    }
    let path = safe_path(&task.path?).ok().filter(|path| path.to_ascii_lowercase().ends_with(".exe"))?;
    Some(Task {
        path,
        start: task.working_dir.and_then(|folder| start(&folder)),
        arguments: task.arguments.unwrap_or_default().trim().into(),
    })
}

fn start(folder: &str) -> Option<String> {
    let folder = folder.strip_suffix(['/', '\\']).unwrap_or(folder);
    if folder == "." { Some(String::new()) } else { safe_path(folder).ok() }
}

#[derive(Deserialize)]
struct RawScript {
    actions: Vec<RawAction>,
}

#[derive(Deserialize)]
struct RawAction {
    install: RawInstall,
}

#[derive(Deserialize)]
struct RawInstall {
    action: String,
}

/// Whether `goggame-<id>.script` does more than name the folder of the saves. Also if it is damaged.
pub fn script_needs_more(bytes: &[u8]) -> bool {
    read(bytes).is_none_or(|script: RawScript| script.actions.iter().any(|action| action.install.action != "savePath"))
}
