//! The pages of the side panel: what each one lists, and what choosing a row does. No drawing here.

use crate::installs::{self, InstallsPage};
use crate::intro::{self, Stop};
use crate::saves::{self, SavesPage};
use crate::session::{Entry, Game, State, View, name, start_of, tool_name};
use machinecove_core::launch::{self, Stand, Switch};
use machinecove_engine::art::{Look, Match, Pick};
use machinecove_engine::errand::Errand;
use machinecove_engine::installs::read::Refusal;
use machinecove_engine::plan::Choice;
use machinecove_engine::settings::Settings;
use std::path::{Path, PathBuf};

/// Where SteamOS and other systems show drives.
pub const MEDIA: &str = "/run/media";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Page {
    Main,
    /// What is set once and then stays.
    Settings,
    /// One page of the introduction.
    Intro(Stop),
    /// Steam is missing, so there is nothing to show.
    NoSteam,
    /// One game, by its key.
    Game(String),
    Rename(String),
    Program(String),
    /// How Steam starts one game.
    Launch(String),
    /// Proton for one game, or for all.
    Proton(Option<String>),
    Folders,
    /// Choosing a folder. `None` lists the places to start from.
    Browse(Option<PathBuf>),
    Accounts,
    Confirm,
    Undo,
    AddSelf,
    /// Pictures to choose from for a game. These are drawn by the picker, not as rows.
    Cover(String),
    /// The pictures in a folder. `None` lists the places to start from.
    CoverFiles(String, Option<PathBuf>),
    /// Games in the store, found by this name or by the game's title.
    CoverGame(String, Option<String>),
    /// SteamGridDB's covers for one of its games, with its number and name.
    CoverGrids(String, u32, String),
    CoverSearch(String),
    Key,
    /// Save backups.
    Saves(SavesPage),
    /// GOG's installers, and what became of installing them.
    Installs(InstallsPage),
    Note {
        title: String,
        text: String,
    },
}

/// What a row does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Act {
    Open(Page),
    /// To the page before.
    Back,
    /// Keep new choices, then go back this many pages.
    Save(Box<Settings>, usize),
    Do(Errand),
    Scan,
    Update,
    Install(u32),
    /// Type a new title for this game.
    Type(String),
    /// Type launch options for this game.
    TypeLaunch(String),
    /// Type a name to find this game by.
    Search(String),
    TakeKey,
    ForgetKey,
    Saves(saves::Do),
    Installs(installs::Do),
    /// Close the introduction, and do not open it by itself again.
    EndIntro,
    Quit,
    /// Only there to be read.
    Nothing,
}

/// What is shown at the end of a row.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Mark {
    #[default]
    None,
    /// One of several, and whether it is the one in use.
    Pick(bool),
    /// On or off by itself.
    Switch(bool),
}

impl Mark {
    /// `None` if there is nothing to be on or off.
    pub fn on(self) -> Option<bool> {
        match self {
            Self::None => None,
            Self::Pick(on) | Self::Switch(on) => Some(on),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: String,
    pub detail: String,
    pub mark: Mark,
    pub act: Act,
}

impl Row {
    pub fn new(label: impl Into<String>, detail: impl Into<String>, act: Act) -> Self {
        Self { label: label.into(), detail: detail.into(), mark: Mark::None, act }
    }

    pub fn pick(label: impl Into<String>, detail: impl Into<String>, in_use: bool, act: Act) -> Self {
        Self { mark: Mark::Pick(in_use), ..Self::new(label, detail, act) }
    }

    pub fn switch(label: impl Into<String>, detail: impl Into<String>, on: bool, act: Act) -> Self {
        Self { mark: Mark::Switch(on), ..Self::new(label, detail, act) }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sheet {
    pub title: String,
    pub text: String,
    pub rows: Vec<Row>,
}

/// What `page` looks like right now. `None` if the thing it is about is gone.
pub fn sheet(page: &Page, view: &View) -> Option<Sheet> {
    let settings = &view.settings;
    let find = |key: &str| view.entries.iter().find(|e| e.key == key);
    Some(match page {
        Page::Main => main_menu(view),
        Page::Settings => settings_page(view),
        Page::Intro(stop) => intro::sheet(*stop, view),
        Page::NoSteam => no_steam(view)?,
        // A program that was still arriving may turn out to be an installer, which has a page of its own.
        Page::Game(key) => game(find(key).filter(|e| e.state != State::Installer)?, view),
        Page::Rename(key) => rename(find(key)?, settings),
        Page::Program(key) => program(find(key)?, settings),
        Page::Launch(key) => launch(find(key)?, settings)?,
        Page::Proton(key) => proton(key.as_deref().map(find), view)?,
        Page::Folders => folders(view),
        Page::Browse(at) => browse(at.as_deref(), settings),
        Page::Accounts => Sheet {
            title: "Steam account".into(),
            text: "Games are added for this account.".into(),
            rows: view
                .users
                .iter()
                .map(|(id, name)| {
                    let act = save(settings, 1, |s| s.user = Some(*id));
                    Row::pick(name, id.to_string(), *id == view.user, act)
                })
                .collect(),
        },
        Page::Confirm => no_steam(view).unwrap_or_else(|| confirm(view)),
        Page::Undo => Sheet {
            title: "Take back the last change?".into(),
            text: format!("This undoes: {}. {}", listed(&view.undo), what_happens(view)),
            rows: vec![Row::new("Take it back", "", Act::Do(Errand::Undo)), Row::new("Keep it", "", Act::Back)],
        },
        Page::AddSelf => Sheet {
            title: "Put MachineCove in Steam?".into(),
            text: format!("It appears with your non-Steam games. {}", what_happens(view)),
            rows: vec![Row::new("Go ahead", "", Act::Do(Errand::AddSelf)), Row::new("Not now", "", Act::Back)],
        },
        Page::Cover(key) | Page::CoverFiles(key, _) | Page::CoverGame(key, _) | Page::CoverGrids(key, ..) => {
            find(key)?.game.as_ref()?;
            Sheet { title: String::new(), text: String::new(), rows: vec![] }
        }
        Page::CoverSearch(key) => Sheet {
            title: "Search another name".into(),
            text: format!("For {}", find(key)?.title),
            rows: vec![Row::new("Type a name", "", Act::Search(key.clone()))],
        },
        Page::Key => key_page(view),
        Page::Saves(page) => saves::sheet(page, view)?,
        Page::Installs(page) => installs::sheet(page, view)?,
        Page::Note { title, text } => {
            Sheet { title: title.clone(), text: text.clone(), rows: vec![Row::new("OK", "", Act::Back)] }
        }
    })
}

fn no_steam(view: &View) -> Option<Sheet> {
    Some(Sheet {
        title: "Steam is not ready".into(),
        text: view.trouble.clone()?,
        rows: vec![Row::new("Look again", "", Act::Scan), Row::new("Close MachineCove", "", Act::Quit)],
    })
}

fn key_page(view: &View) -> Sheet {
    let file = machinecove_engine::key::FILE;
    let (text, first) = if view.has_key {
        (format!("Your key is in use. For another one, copy a new {file} to your home folder."), "Look for a new one")
    } else {
        let home = machinecove_engine::here::home().map(|h| h.display().to_string()).unwrap_or_default();
        let steps = format!(
            "1. On your PC, sign in to steamgriddb.com and copy your API key from Preferences, API.\n\
             2. Paste it into a new text file called {file}.\n\
             3. Copy that file to {home}, for example with WinSCP."
        );
        (steps, "Look for the file")
    };
    let mut rows = vec![Row::new(first, format!("{file} in your home folder"), Act::TakeKey)];
    if view.has_key {
        rows.push(Row::new("Forget the key", "Covers you picked stay", Act::ForgetKey));
    }
    rows.push(Row::new("Back", "", Act::Back));
    Sheet { title: "SteamGridDB key".into(), text, rows }
}

/// Where a game's cover comes from, in a few words.
fn cover_from(look: &Look) -> &'static str {
    match (&look.cover, look.store) {
        (Some(Pick::Picked(_)), _) => "Your pick",
        (Some(Pick::Painted), _) | (_, Some(Match::Nothing)) => "Painted",
        (_, Some(Match::App(_))) => "From the store game you chose",
        _ => "Automatic",
    }
}

fn save(settings: &Settings, back: usize, change: impl FnOnce(&mut Settings)) -> Act {
    let mut settings = settings.clone();
    change(&mut settings);
    Act::Save(Box::new(settings), back)
}

/// The choices for one game, changed.
pub fn choose(settings: &Settings, place: &Path, change: impl FnOnce(&mut Choice)) -> Settings {
    let mut settings = settings.clone();
    change(settings.choices.entry(place.to_path_buf()).or_default());
    settings
}

fn main_menu(view: &View) -> Sheet {
    let folders = match view.settings.folders.as_slice() {
        [] => "None yet".to_string(),
        [one] => name(one),
        many => format!("{} folders", many.len()),
    };
    // What needs a decision comes first.
    let mut rows = installs::menu_rows(view);
    rows.extend(saves::unfinished_rows(view));
    rows.push(Row::new("Look for new games", "", Act::Scan));
    rows.push(Row::new("Games folders", folders, Act::Open(Page::Folders)));
    if !view.undo.is_empty() {
        rows.push(Row::new("Take back the last change", listed(&view.undo), Act::Open(Page::Undo)));
    }
    let is_gone = !view.missing.is_empty() && !view.settings.remove_missing;
    let detail = if is_gone { "The folder of a game is gone" } else { "Sounds, pictures, Proton and saves" };
    rows.push(Row::new("Settings", detail, Act::Open(Page::Settings)));
    if !view.own_entry {
        rows.push(Row::new("Put MachineCove in Steam", "Opens it from Gaming Mode", Act::Open(Page::AddSelf)));
    }
    rows.push(Row::new("How MachineCove works", "", Act::Open(Page::Intro(Stop::Welcome))));
    rows.push(Row::new(
        "Update MachineCove",
        format!("This is version {}", machinecove_engine::here::VERSION),
        Act::Update,
    ));
    rows.push(Row::new("Close MachineCove", "", Act::Quit));
    Sheet { title: "Menu".into(), text: String::new(), rows }
}

fn settings_page(view: &View) -> Sheet {
    let on = view.settings.sounds;
    let detail = if on { "When you move, choose and go back" } else { "Off" };
    let mut rows = vec![Row::switch("Sounds", detail, on, save(&view.settings, 0, |s| s.sounds = !on))];
    let on = view.settings.lookups;
    let detail = match (on, view.has_key) {
        (true, true) => "Titles go to Steam and SteamGridDB",
        (true, false) => "Titles go to Steam's store",
        (false, _) => "Off. New games get painted ones",
    };
    let act = save(&view.settings, 0, |s| s.lookups = !on);
    rows.push(Row::switch("Look for pictures online", detail, on, act));
    let key = if view.has_key { "In use" } else { "For more pictures" };
    rows.push(Row::new("SteamGridDB key", key, Act::Open(Page::Key)));
    let proton = tool_name(&view.tools, &view.settings.options().tool);
    rows.push(Row::new("Proton for new games", proton, Act::Open(Page::Proton(None))));
    let on = view.settings.delete_installers;
    let act = save(&view.settings, 0, |s| s.delete_installers = !on);
    let detail = if on { "Only once the game is complete" } else { "Off. They stay where they are" };
    rows.push(Row::switch("Delete installers after installing", detail, on, act));
    if !view.missing.is_empty() || view.settings.remove_missing {
        let on = view.settings.remove_missing;
        let detail = if view.missing.is_empty() { "On".into() } else { format!("Missing: {}", listed(&view.missing)) };
        let act = save(&view.settings, 0, |s| s.remove_missing = !on);
        rows.push(Row::switch("Take out games whose folder is gone", detail, on, act));
    }
    rows.extend(saves::settings_rows(view));
    if view.users.len() > 1 {
        let user = view.users.iter().find(|(id, _)| *id == view.user).map(|(_, n)| n.clone()).unwrap_or_default();
        rows.push(Row::new("Steam account", user, Act::Open(Page::Accounts)));
    }
    Sheet { title: "Settings".into(), text: String::new(), rows }
}

fn game(entry: &Entry, view: &View) -> Sheet {
    let mut sheet = Sheet { title: entry.title.clone(), text: entry.about.clone(), rows: vec![] };
    let Some(game) = &entry.game else {
        sheet.text = "You added this one to Steam yourself, so MachineCove leaves it alone.".into();
        sheet.rows.push(Row::new("Back", "", Act::Back));
        return sheet;
    };
    let key = || entry.key.clone();
    let include = |yes| Act::Save(Box::new(choose(&view.settings, &game.place, |c| c.include = Some(yes))), 1);
    sheet.rows.extend(installs::row(entry));
    if entry.state == State::NotReady {
        if entry.about == Refusal::Copying.to_string() {
            sheet.text = installs::still_copying();
        }
        sheet.rows.push(Row::new("Look again", "", Act::Scan));
        return sheet;
    }
    if entry.state == State::Theirs && !entry.ticked {
        sheet.text = "You added this one to Steam yourself. MachineCove can look after it from now on.".into();
        sheet.rows.push(Row::new("Let MachineCove manage it", "It keeps its saves", include(true)));
        return sheet;
    }
    sheet.rows.push(Row::new("Title", &entry.title, Act::Open(Page::Rename(key()))));
    sheet.rows.push(Row::new("Cover", cover_from(&game.look), Act::Open(Page::Cover(key()))));
    let exe = game.exe.as_deref().map(name).unwrap_or_default();
    sheet.rows.push(Row::new("Program", exe, Act::Open(Page::Program(key()))));
    sheet.rows.push(Row::new("Proton", tool_name(&view.tools, &game.tool), Act::Open(Page::Proton(Some(key())))));
    let line = launch_line(game, &view.settings);
    let line = if line.is_empty() { "None" } else { line };
    sheet.rows.push(Row::new("Launch options", line, Act::Open(Page::Launch(key()))));
    sheet.rows.extend(saves::row(entry, view));
    sheet.rows.push(match (entry.state, entry.ticked) {
        (State::Managed, true) => Row::new("Take out of Steam", "The game and its saves stay", include(false)),
        (State::Managed, false) => Row::new("Keep in Steam", "", include(true)),
        (_, true) => Row::new("Leave out", "", include(false)),
        (_, false) => Row::new("Include", "", include(true)),
    });
    sheet
}

fn rename(entry: &Entry, settings: &Settings) -> Sheet {
    let mut rows = vec![Row::new("Type a title", "", Act::Type(entry.key.clone()))];
    if let Some(game) = &entry.game {
        let folder = name(&game.place);
        let file = game.exe.as_ref().and_then(|e| e.file_stem()).map(|s| s.to_string_lossy().into_owned());
        for title in [Some(folder), file].into_iter().flatten().filter(|t| *t != entry.title) {
            let act = Act::Save(Box::new(choose(settings, &game.place, |c| c.title = Some(title.clone()))), 1);
            rows.push(Row::new(title, "", act));
        }
    }
    Sheet { title: "Title".into(), text: format!("Now: {}", entry.title), rows }
}

/// The user typed a title.
pub fn renamed(entry: &Entry, settings: &Settings, typed: &str) -> Option<Settings> {
    let title: String = typed.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
    let game = entry.game.as_ref().filter(|_| !title.is_empty() && title != entry.title)?;
    Some(choose(settings, &game.place, |c| c.title = Some(title)))
}

fn program(entry: &Entry, settings: &Settings) -> Sheet {
    let mut rows = Vec::new();
    if let Some(game) = &entry.game {
        for exe in &game.programs {
            let inside = exe.strip_prefix(&game.place).unwrap_or(exe).parent().unwrap_or(Path::new(""));
            let act = Act::Save(Box::new(choose(settings, &game.place, |c| c.exe = Some(exe.clone()))), 1);
            rows.push(Row::pick(name(exe), inside.display().to_string(), game.exe.as_ref() == Some(exe), act));
        }
        // The current one first, then the ones nearest to the top of the folder.
        rows.sort_by_key(|r| (r.mark != Mark::Pick(true), r.detail.matches('/').count(), r.detail.clone()));
    }
    Sheet { title: "Program".into(), text: format!("What starts {}?", entry.title), rows }
}

/// The launch options as last chosen, which the worker may not know yet.
fn launch_line<'a>(game: &'a Game, settings: &'a Settings) -> &'a str {
    let chosen = settings.choices.get(&game.place).and_then(|c| c.launch.as_deref());
    chosen.filter(|_| !game.launch.is_theirs).unwrap_or(&game.launch.line)
}

/// The options to start typing with. `None` if they are not to be changed here.
pub fn launch_to_type(entry: &Entry, settings: &Settings) -> Option<String> {
    let game = entry.game.as_ref().filter(|g| !g.launch.is_theirs)?;
    Some(launch_line(game, settings).to_string())
}

/// The user typed launch options.
pub fn launch_typed(entry: &Entry, settings: &Settings, typed: &str) -> Option<Settings> {
    let (now, line) = (launch_to_type(entry, settings)?, launch::tidied(typed));
    (line != now).then(|| choose_launch(entry, settings, line))?
}

fn choose_launch(entry: &Entry, settings: &Settings, line: String) -> Option<Settings> {
    Some(choose(settings, &entry.game.as_ref()?.place, |c| c.launch = Some(line)))
}

fn launch(entry: &Entry, settings: &Settings) -> Option<Sheet> {
    let game = entry.game.as_ref()?;
    let line = launch_line(game, settings);
    let shown = if line.is_empty() { "None".into() } else { start_of(line) };
    let title = "Launch options".to_string();
    if game.launch.is_theirs {
        let text = format!(
            "Now: {shown}\n\nYou changed this in Steam, so it stays. To change it again, open the game's Properties in Steam."
        );
        return Some(Sheet { title, text, rows: vec![Row::new("Back", "", Act::Back)] });
    }
    let mut text = format!("For {}\nNow: {shown}", entry.title);
    let mut rows = Vec::new();
    for switch in Switch::ALL {
        let (label, detail) = match switch {
            Switch::OldGraphics => ("Older graphics mode", "For a game that stays black or crashes"),
            Switch::DirectX11 => ("Use DirectX 11", "Works in some games, mostly Unreal ones"),
            Switch::Window => ("Start in a window", "Works in some games"),
            Switch::Mods => ("Load mods from the game folder", "For mod loaders such as BepInEx"),
            Switch::Log => ("Write a log file", "In your home folder. Its name starts with steam-"),
        };
        rows.push(match (switch.stand(line), switch.turned(line)) {
            (Some(stand), Some(turned)) => {
                let act = Act::Save(Box::new(choose_launch(entry, settings, turned)?), 0);
                Row::switch(label, detail, stand == Stand::On, act)
            }
            (Some(_), None) => Row::new(label, "You set your own value", Act::Nothing),
            (None, _) => continue,
        });
    }
    if rows.is_empty() {
        text += "\n\nThe usual switches cannot be used with this line.";
    }
    rows.push(Row::new(
        "Type your own",
        "As in Steam, with %command% for the game",
        Act::TypeLaunch(entry.key.clone()),
    ));
    if !line.is_empty() {
        rows.push(Row::new("Clear", "", Act::Save(Box::new(choose_launch(entry, settings, String::new())?), 0)));
    }
    Some(Sheet { title, text, rows })
}

#[allow(clippy::option_option)]
fn proton(entry: Option<Option<&Entry>>, view: &View) -> Option<Sheet> {
    let (text, current, game) = match entry {
        None => ("For every game without a choice of its own.".into(), view.settings.options().tool, None),
        Some(entry) => {
            let game = entry?.game.as_ref()?;
            (format!("For {}", entry?.title), game.tool.clone(), Some(game))
        }
    };
    let rows = view.tools.iter().map(|t| {
        let detail = if t.installed { "" } else { "Not installed" };
        let act = match (game, t.installed, t.app_id) {
            (_, false, Some(id)) => Act::Install(id),
            (Some(game), ..) => {
                Act::Save(Box::new(choose(&view.settings, &game.place, |c| c.tool = Some(t.name.clone()))), 1)
            }
            (None, ..) => save(&view.settings, 1, |s| s.tool = Some(t.name.clone())),
        };
        let row = Row::pick(&t.display_name, detail, t.name == current, act);
        (t.name != current, !t.installed, row)
    });
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|(other, missing, _)| (*other, *missing));
    Some(Sheet { title: "Proton".into(), text, rows: rows.into_iter().map(|(.., row)| row).collect() })
}

fn folders(view: &View) -> Sheet {
    let settings = &view.settings;
    let mut rows: Vec<Row> = settings
        .folders
        .iter()
        .map(|f| {
            let act = save(settings, 0, |s| s.folders.retain(|x| x != f));
            Row::new(format!("Stop using {}", name(f)), f.display().to_string(), act)
        })
        .collect();
    rows.push(Row::new("Add a folder", "", Act::Open(Page::Browse(None))));
    let text = if view.unread.is_empty() {
        "Each folder in here is one game. Installers from GOG can lie here too.".into()
    } else {
        format!("Could not be read: {}", view.unread.join("; "))
    };
    Sheet { title: "Games folders".into(), text, rows }
}

fn browse(at: Option<&Path>, settings: &Settings) -> Sheet {
    let open = |p: PathBuf| Act::Open(Page::Browse(Some(p)));
    let Some(at) = at else {
        let rows = starting_places().into_iter().map(|p| {
            let is_home = machinecove_engine::here::home().is_ok_and(|h| h == p);
            Row::new(if is_home { "Home folder".into() } else { name(&p) }, p.display().to_string(), open(p))
        });
        return Sheet {
            title: "Where are your games?".into(),
            text: "Choose the folder that holds them, with one folder for each game.".into(),
            rows: rows.collect(),
        };
    };
    let inside = subfolders(at);
    let mut rows = Vec::new();
    if settings.folders.iter().any(|f| f == at) {
        rows.push(Row::new("You already use this folder", "", Act::Nothing));
    } else {
        let detail = match inside.len() {
            0 => "It has no folders inside".to_string(),
            1 => "1 folder inside".into(),
            n => format!("{n} folders inside"),
        };
        rows.push(Row::new("Use this folder", detail, save(settings, usize::MAX, |s| s.folders.push(at.into()))));
    }
    rows.extend(inside.into_iter().map(|p| Row::new(name(&p), "", open(p))));
    Sheet { title: name(at), text: at.display().to_string(), rows }
}

/// Downloads, the home folder, and any SD card or drive.
pub fn starting_places() -> Vec<PathBuf> {
    let mut places = Vec::new();
    if let Ok(home) = machinecove_engine::here::home() {
        places.extend([home.join("Downloads"), home.join("Games"), home].into_iter().filter(|p| p.is_dir()));
    }
    places.extend(drives());
    places
}

/// SD cards and other drives.
pub fn drives() -> Vec<PathBuf> {
    let mut all = Vec::new();
    for drive in subfolders(Path::new(MEDIA)) {
        // Either the drive itself, or a user's folder that holds drives.
        let inner = subfolders(&drive);
        let is_users = std::env::var("USER").is_ok_and(|u| name(&drive) == u);
        all.extend(if is_users { inner } else { vec![drive] });
    }
    all
}

pub fn subfolders(at: &Path) -> Vec<PathBuf> {
    let mut all: Vec<PathBuf> = std::fs::read_dir(at)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !name(p).starts_with('.'))
        .collect();
    all.sort_by_key(|p| name(p).to_lowercase());
    all
}

fn confirm(view: &View) -> Sheet {
    let mut text = view.changes.iter().take(9).cloned().collect::<Vec<_>>().join("\n");
    if view.changes.len() > 9 {
        text += &format!("\nand {} more", view.changes.len() - 9);
    }
    if !view.problems.is_empty() {
        let mut rows: Vec<Row> = view
            .installs
            .iter()
            .filter_map(|t| {
                Some(Row::new(format!("Install {}", t.display_name), "Steam opens it", Act::Install(t.app_id?)))
            })
            .collect();
        rows.push(Row::new("Look again", "", Act::Scan));
        return Sheet { title: "First, one thing".into(), text: view.problems.join("\n"), rows };
    }
    let go = Act::Do(Errand::Apply(view.fingerprint.clone()));
    if view.changes.is_empty() {
        let (title, rows) = if view.covers == 0 {
            ("Steam is up to date", vec![Row::new("OK", "", Act::Back)])
        } else {
            ("Add missing pictures?", vec![Row::new("Add pictures", "", go), Row::new("Not now", "", Act::Back)])
        };
        let text = match view.covers {
            0 => String::new(),
            1 => "1 game lacks pictures in Steam. Steam keeps running.".into(),
            n => format!("{n} games lack pictures in Steam. Steam keeps running."),
        };
        return Sheet { title: title.into(), text, rows };
    }
    Sheet {
        title: "Make these changes?".into(),
        text: format!("{text}\n\n{}", what_happens(view)),
        rows: vec![Row::new("Go ahead", "", go), Row::new("Not now", "", Act::Back)],
    }
}

pub fn what_happens(view: &View) -> &'static str {
    if view.gaming {
        "The screen goes to Desktop Mode for about a minute and comes back by itself. A backup is made first."
    } else {
        "Steam closes for a moment and starts again. A backup is made first."
    }
}

/// The first few of a list, on one line.
fn listed(all: &[String]) -> String {
    let start = all.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    if all.len() > 3 { format!("{start} and {} more", all.len() - 3) } else { start }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::covers::Source;
    use machinecove_engine::plan::Launch;
    use machinecove_engine::steam::Tool;

    fn entry(state: State, ticked: bool) -> Entry {
        let game = Game {
            place: "/games/Ox".into(),
            exe: Some("/games/Ox/bin/ox64.exe".into()),
            programs: vec!["/games/Ox/bin/ox64.exe".into(), "/games/Ox/config.exe".into()],
            tool: "proton_experimental".into(),
            launch: Launch::default(),
            look: Look::default(),
            app_id: None,
            shared_by: vec![],
        };
        let (key, title) = ("/games/Ox".to_string(), "Ox".to_string());
        Entry {
            key,
            title,
            about: String::new(),
            source: Source::None,
            state,
            ticked,
            game: Some(game),
            offer: None,
            install: None,
        }
    }

    fn view(entry: Entry) -> View {
        let tool = |name: &str, shown: &str, id, installed| Tool {
            name: name.into(),
            display_name: shown.into(),
            aliases: vec![],
            app_id: id,
            installed,
        };
        View {
            entries: vec![entry],
            tools: vec![
                tool("GE-Proton10-1", "GE-Proton10-1", None, true),
                tool("proton_9", "Proton 9", Some(9), false),
                tool("proton_experimental", "Proton Experimental", Some(1), true),
            ],
            ..View::default()
        }
    }

    fn labels(sheet: &Sheet) -> Vec<&str> {
        sheet.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn saved(row: &Row) -> (&Settings, usize) {
        let Act::Save(settings, back) = &row.act else { panic!("{row:?}") };
        (settings, *back)
    }

    #[test]
    fn the_page_of_the_folders_says_what_can_lie_in_them() {
        let s = sheet(&Page::Folders, &View::default()).unwrap();
        assert_eq!(s.title, "Games folders");
        assert_eq!(s.text, "Each folder in here is one game. Installers from GOG can lie here too.");
    }

    #[test]
    fn every_page_has_a_row_to_choose() {
        let key = "/games/Ox".to_string();
        for state in [State::Waiting, State::Declined, State::NotReady, State::Managed, State::Theirs] {
            for ticked in [true, false] {
                let v = view(entry(state, ticked));
                for page in [
                    Page::Main,
                    Page::Settings,
                    Page::Intro(Stop::Folder),
                    Page::Game(key.clone()),
                    Page::Rename(key.clone()),
                    Page::Program(key.clone()),
                    Page::Proton(Some(key.clone())),
                    Page::Launch(key.clone()),
                    Page::Proton(None),
                    Page::Folders,
                    Page::Confirm,
                    Page::Undo,
                    Page::AddSelf,
                    Page::CoverSearch(key.clone()),
                    Page::Key,
                    Page::Note { title: "a".into(), text: "b".into() },
                ] {
                    assert!(!sheet(&page, &v).unwrap().rows.is_empty(), "{page:?}");
                }
            }
        }
        assert_eq!(sheet(&Page::Game("gone".into()), &view(entry(State::Waiting, true))), None);
        assert_eq!(sheet(&Page::Game(key), &view(entry(State::Installer, false))), None);
        assert_eq!(sheet(&Page::Proton(Some("gone".into())), &view(entry(State::Waiting, true))), None);
    }

    #[test]
    fn what_is_still_copying_says_when_it_goes_on() {
        let page = |about: &str| {
            let one = Entry { about: about.into(), ..entry(State::NotReady, false) };
            sheet(&Page::Game(one.key.clone()), &view(one)).unwrap()
        };
        let s = page("Still copying");
        assert!(s.text.starts_with("Still copying.\n\nMachineCove looks again by itself."), "{}", s.text);
        assert_eq!(labels(&s), ["Look again"]);
        assert_eq!(page("Installing").text, "Installing");
    }

    #[test]
    fn a_managed_game_can_be_taken_out_and_kept_after_all() {
        let page = Page::Game("/games/Ox".into());
        let out = sheet(&page, &view(entry(State::Managed, true))).unwrap();
        assert_eq!(labels(&out), ["Title", "Cover", "Program", "Proton", "Launch options", "Take out of Steam"]);
        assert_eq!(saved(&out.rows[5]).0.choices[Path::new("/games/Ox")].include, Some(false));
        let keep = sheet(&page, &view(entry(State::Managed, false))).unwrap();
        assert_eq!(saved(&keep.rows[5]).0.choices[Path::new("/games/Ox")].include, Some(true));
    }

    #[test]
    fn the_cover_row_says_where_the_cover_comes_from() {
        for (look, words) in [
            (Look::default(), "Automatic"),
            (Look { cover: Some(Pick::Picked("a.jpg".into())), store: Some(Match::App(1)) }, "Your pick"),
            (Look { cover: Some(Pick::Automatic), store: Some(Match::App(1)) }, "From the store game you chose"),
            (Look { cover: None, store: Some(Match::Nothing) }, "Painted"),
        ] {
            let mut e = entry(State::Managed, true);
            e.game.as_mut().unwrap().look = look;
            let s = sheet(&Page::Game("/games/Ox".into()), &view(e)).unwrap();
            assert_eq!(
                (s.rows[1].detail.as_str(), &s.rows[1].act),
                (words, &Act::Open(Page::Cover("/games/Ox".into())))
            );
        }
    }

    #[test]
    fn launch_options_are_switched_typed_and_cleared() {
        let page = Page::Launch("/games/Ox".into());
        let mut v = view(entry(State::Managed, true));
        let labels_of = |v: &View| labels(&sheet(&page, v).unwrap()).join(", ");
        assert!(!labels_of(&v).contains("Clear") && labels_of(&v).ends_with("Type your own"));
        // Two in a row, before the worker has caught up with the first.
        for label in ["Start in a window", "Write a log file"] {
            let s = sheet(&page, &v).unwrap();
            let row = s.rows.iter().find(|r| r.label == label).unwrap();
            assert_eq!((row.mark.on(), saved(row).1), (Some(false), 0));
            v.settings = saved(row).0.clone();
        }
        let line = |s: &Settings| s.choices[Path::new("/games/Ox")].launch.clone().unwrap();
        assert_eq!(line(&v.settings), "PROTON_LOG=1 %command% -windowed");
        let s = sheet(&page, &v).unwrap();
        assert_eq!(s.rows.iter().filter(|r| r.mark.on() == Some(true)).count(), 2);
        assert_eq!(
            (s.rows.last().unwrap().label.as_str(), line(saved(s.rows.last().unwrap()).0)),
            ("Clear", String::new())
        );

        let (e, settings) = (v.entries[0].clone(), v.settings.clone());
        let typed = |text: &str| launch_typed(&e, &settings, text);
        assert_eq!(typed(" PROTON_LOG=1 %command% -windowed\n"), None, "nothing new");
        v.settings = typed("PROTON_LOG=+seh %command%").unwrap();
        let s = sheet(&page, &v).unwrap();
        let log = s.rows.iter().find(|r| r.label == "Write a log file").unwrap();
        assert_eq!((log.mark.on(), &log.act), (None, &Act::Nothing));
        v.settings = typed("-name \"Ox").unwrap();
        assert_eq!(labels_of(&v), "Type your own, Clear");
    }

    #[test]
    fn launch_options_from_steam_are_only_shown() {
        let mut e = entry(State::Managed, true);
        e.game.as_mut().unwrap().launch = Launch { line: "-mine".into(), is_theirs: true };
        assert_eq!(launch_typed(&e, &Settings::default(), "-other"), None);
        let mut v = view(e);
        v.settings = choose(&v.settings, Path::new("/games/Ox"), |c| c.launch = Some("-ours".into()));
        let s = sheet(&Page::Launch("/games/Ox".into()), &v).unwrap();
        assert!(s.text.contains("-mine") && !s.text.contains("-ours") && labels(&s) == ["Back"]);
    }

    /// Everything that the two pages can have, except what needs a decision.
    fn full_view() -> View {
        let mut v = view(entry(State::Managed, true));
        v.missing = vec!["Elk".into()];
        v.users = vec![(1, "Captain".into()), (2, "Mate".into())];
        v.undo = vec!["Add Ox".into()];
        v
    }

    #[test]
    fn the_menu_has_what_there_is_to_do_and_fits_without_scrolling() {
        let mut v = full_view();
        let menu = sheet(&Page::Main, &v).unwrap();
        let all = [
            "Look for new games",
            "Games folders",
            "Take back the last change",
            "Settings",
            "Put MachineCove in Steam",
            "How MachineCove works",
            "Update MachineCove",
            "Close MachineCove",
        ];
        assert_eq!(labels(&menu), all);
        // 72 units each, and the panel has room for about 600.
        assert!(menu.rows.len() <= 8);
        (v.undo, v.own_entry) = (vec![], true);
        let some: Vec<_> = all.into_iter().filter(|l| !l.starts_with("Take back") && !l.starts_with("Put")).collect();
        assert_eq!(labels(&sheet(&Page::Main, &v).unwrap()), some);
    }

    #[test]
    fn settings_have_what_there_is_to_set() {
        let all = [
            "Sounds",
            "Look for pictures online",
            "SteamGridDB key",
            "Proton for new games",
            "Delete installers after installing",
            "Take out games whose folder is gone",
            "Where save backups go",
            "List of save places",
            "Steam account",
        ];
        let mut v = full_view();
        let s = sheet(&Page::Settings, &v).unwrap();
        assert_eq!((s.title.as_str(), labels(&s)), ("Settings", all.to_vec()));
        for (label, page) in [
            ("SteamGridDB key", Page::Key),
            ("Proton for new games", Page::Proton(None)),
            ("Steam account", Page::Accounts),
        ] {
            assert_eq!(s.rows.iter().find(|r| r.label == label).unwrap().act, Act::Open(page));
        }
        (v.missing, v.users) = (vec![], vec![(1, "Captain".into())]);
        let some: Vec<_> =
            all.into_iter().filter(|l| !l.starts_with("Take out") && !l.starts_with("Steam a")).collect();
        assert_eq!(labels(&sheet(&Page::Settings, &v).unwrap()), some);
    }

    #[test]
    fn the_menu_says_when_the_folder_of_a_game_is_gone() {
        let detail = |v: &View| {
            let s = sheet(&Page::Main, v).unwrap();
            let row = s.rows.iter().find(|r| r.act == Act::Open(Page::Settings)).unwrap();
            row.detail.clone()
        };
        let mut v = full_view();
        assert_eq!(detail(&v), "The folder of a game is gone");
        v.settings.remove_missing = true;
        assert_eq!(detail(&v), "Sounds, pictures, Proton and saves", "it is looked after already");
        (v.settings.remove_missing, v.missing) = (false, vec![]);
        assert_eq!(detail(&v), "Sounds, pictures, Proton and saves");
    }

    #[test]
    fn a_switch_can_be_told_from_one_of_several() {
        let mut v = view(entry(State::Managed, true));
        v.missing = vec!["Elk".into()];
        v.users = vec![(1, "Captain".into()), (2, "Mate".into())];
        let key = "/games/Ox".to_string();
        let kinds = |page: &Page| {
            let rows = sheet(page, &v).unwrap().rows;
            let count = |is: fn(&Mark) -> bool| rows.iter().filter(|r| is(&r.mark)).count();
            (count(|m| matches!(m, Mark::Switch(_))), count(|m| matches!(m, Mark::Pick(_))))
        };
        assert_eq!(kinds(&Page::Settings), (4, 0), "sounds, looking online, installers, missing games");
        assert_eq!(kinds(&Page::Launch(key.clone())), (5, 0));
        for (page, several) in [
            (Page::Proton(None), 3),
            (Page::Proton(Some(key.clone())), 3),
            (Page::Program(key), 2),
            (Page::Accounts, 2),
        ] {
            assert_eq!(kinds(&page), (0, several), "{page:?}");
        }
    }

    #[test]
    fn looking_online_can_be_turned_off_and_on() {
        let mut v = view(entry(State::Managed, true));
        for on in [true, false] {
            let s = sheet(&Page::Settings, &v).unwrap();
            let row = s.rows.iter().find(|r| r.label == "Look for pictures online").unwrap();
            let (settings, back) = saved(row);
            assert_eq!((row.mark.on(), settings.lookups, back), (Some(on), !on, 0));
            v.settings = settings.clone();
        }
    }

    #[test]
    fn deleting_installers_is_off_until_it_is_turned_on() {
        let mut v = view(entry(State::Managed, true));
        for on in [false, true, false] {
            let s = sheet(&Page::Settings, &v).unwrap();
            let row = s.rows.iter().find(|r| r.label == "Delete installers after installing").unwrap();
            let detail = if on { "Only once the game is complete" } else { "Off. They stay where they are" };
            assert_eq!((row.mark.on(), row.detail.as_str()), (Some(on), detail));
            let (settings, back) = saved(row);
            assert_eq!((settings.delete_installers, back), (!on, 0));
            v.settings = settings.clone();
        }
    }

    #[test]
    fn sounds_can_be_turned_off_and_on() {
        let mut v = view(entry(State::Managed, true));
        for on in [true, false, true] {
            let s = sheet(&Page::Settings, &v).unwrap();
            let detail = if on { "When you move, choose and go back" } else { "Off" };
            assert_eq!((s.rows[0].mark, s.rows[0].detail.as_str()), (Mark::Switch(on), detail));
            let (settings, back) = saved(&s.rows[0]);
            assert_eq!((settings.sounds, back), (!on, 0));
            v.settings = settings.clone();
        }
    }

    #[test]
    fn a_key_can_be_added_and_forgotten() {
        let mut v = view(entry(State::Managed, true));
        let s = sheet(&Page::Key, &v).unwrap();
        assert!(s.text.contains("steamgriddb.txt") && labels(&s) == ["Look for the file", "Back"]);
        v.has_key = true;
        assert_eq!(labels(&sheet(&Page::Key, &v).unwrap()), ["Look for a new one", "Forget the key", "Back"]);
    }

    #[test]
    fn other_shortcuts_are_left_alone() {
        let theirs = Entry { game: None, ..entry(State::Theirs, true) };
        let s = sheet(&Page::Game("/games/Ox".into()), &view(theirs)).unwrap();
        assert_eq!(labels(&s), ["Back"]);
        let theirs = Entry { game: None, ..entry(State::Theirs, true) };
        assert_eq!(sheet(&Page::Cover("/games/Ox".into()), &view(theirs)), None);
    }

    #[test]
    fn choices_do_not_disturb_each_other() {
        let mut v = view(entry(State::Waiting, true));
        v.settings = choose(&v.settings, Path::new("/games/Ox"), |c| c.title = Some("Ox!".into()));
        let s = sheet(&Page::Program("/games/Ox".into()), &v).unwrap();
        assert_eq!(labels(&s), ["ox64.exe", "config.exe"]);
        assert_eq!(s.rows[0].mark.on(), Some(true));
        let (settings, back) = saved(&s.rows[1]);
        let choice = &settings.choices[Path::new("/games/Ox")];
        assert_eq!((choice.title.as_deref(), back), (Some("Ox!"), 1));
        assert_eq!(choice.exe.as_deref(), Some(Path::new("/games/Ox/config.exe")));
    }

    #[test]
    fn steam_is_never_closed_without_asking() {
        let mut v = view(entry(State::Waiting, true));
        v.undo = vec!["added Ox".into()];
        for page in [Page::Main, Page::Settings, Page::Game("/games/Ox".into()), Page::Folders] {
            let s = sheet(&page, &v).unwrap();
            assert!(!s.rows.iter().any(|r| matches!(r.act, Act::Do(_))), "{page:?}");
        }
        for page in [Page::Undo, Page::AddSelf] {
            assert!(sheet(&page, &v).unwrap().text.contains("Steam closes for a moment"));
        }
    }

    #[test]
    fn without_steam_nothing_claims_to_be_up_to_date() {
        let mut v = View { trouble: Some("Steam was not found.".into()), ..View::default() };
        for page in [Page::NoSteam, Page::Confirm] {
            let s = sheet(&page, &v).unwrap();
            assert_eq!((s.text.as_str(), &s.rows[0].act), ("Steam was not found.", &Act::Scan));
        }
        v.trouble = None;
        assert_eq!(sheet(&Page::NoSteam, &v), None);
        assert_eq!(sheet(&Page::Confirm, &v).unwrap().title, "Steam is up to date");
    }

    #[test]
    fn a_missing_proton_is_offered_for_installing() {
        let s = sheet(&Page::Proton(None), &view(entry(State::Waiting, true))).unwrap();
        assert_eq!(labels(&s), ["Proton Experimental", "GE-Proton10-1", "Proton 9"]);
        assert_eq!(s.rows[2].act, Act::Install(9));
        assert_eq!(saved(&s.rows[1]).0.tool.as_deref(), Some("GE-Proton10-1"));

        let mut v = view(entry(State::Waiting, true));
        (v.changes, v.problems) = (vec!["Add Ox".into()], vec!["Proton 9 is not installed.".into()]);
        v.installs = vec![v.tools[1].clone()];
        let s = sheet(&Page::Confirm, &v).unwrap();
        assert_eq!(labels(&s), ["Install Proton 9", "Look again"], "there must be no way to go ahead");
    }

    #[test]
    fn asking_says_what_will_happen() {
        let mut v = view(entry(State::Waiting, true));
        v.changes = (0..12).map(|i| format!("Add Game {i}")).collect();
        (v.gaming, v.fingerprint) = (true, "abc".into());
        let s = sheet(&Page::Confirm, &v).unwrap();
        assert!(s.text.contains("Add Game 8") && s.text.contains("and 3 more") && s.text.contains("Desktop Mode"));
        assert_eq!(s.rows[0].act, Act::Do(Errand::Apply("abc".into())));
        v.gaming = false;
        assert!(sheet(&Page::Confirm, &v).unwrap().text.contains("Steam closes for a moment"));
    }

    #[test]
    fn a_typed_title_is_tidied_and_an_empty_one_ignored() {
        let (e, settings) = (entry(State::Waiting, true), Settings::default());
        let title =
            |typed: &str| renamed(&e, &settings, typed).and_then(|s| s.choices[&e.game.as_ref()?.place].title.clone());
        assert_eq!(title("  Big \n Ox "), Some("Big Ox".into()));
        assert_eq!((title("  "), title("Ox")), (None, None));
    }

    #[test]
    fn a_folder_is_found_by_walking_there() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["Zoo", "alpha", ".hidden"] {
            std::fs::create_dir(dir.path().join(name)).unwrap();
        }
        let s = browse(Some(dir.path()), &Settings::default());
        assert_eq!(labels(&s), ["Use this folder", "alpha", "Zoo"]);
        let (settings, back) = saved(&s.rows[0]);
        assert_eq!((settings.folders.as_slice(), back), ([dir.path().to_path_buf()].as_slice(), usize::MAX));
        assert_eq!(labels(&browse(Some(dir.path()), settings))[0], "You already use this folder");
        let list = sheet(&Page::Folders, &View { settings: settings.clone(), ..View::default() }).unwrap();
        assert!(saved(&list.rows[0]).0.folders.is_empty());
    }
}
