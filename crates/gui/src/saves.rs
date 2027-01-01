//! The pages for backing up and restoring saves: what each one lists, and what it needs to know first. No drawing
//! and no files here.

use crate::installs;
use crate::menu::{Act, Page, Row, Sheet};
use crate::session::{Ending, Entry, View};
use jiff::{ToSpan, Zoned};
use machinecove_core::names::shown;
use machinecove_core::saves::{Kind, Place, Root};
use machinecove_engine::saves::store::{Backup, Sort};
use machinecove_engine::saves::{
    Basis, Comparison, Doubt, Found, ListState, Registry, Shelf, Step, Survey, chosen_folder,
};
use machinecove_engine::size::size_in_words;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// Games are named by the key of their entry, and backups by their file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavesPage {
    Game(String),
    /// A restore that did not come to its end. The key may be the game's number in Steam, if the game is not known.
    Unfinished(String),
    /// A second look before such a restore is left as it is.
    GiveUp(String),
    /// The same if the copy from before the restore is not there.
    GiveUpWithout(String, PathBuf),
    /// What to back up.
    Choose(String),
    /// A folder of the game to add. Without one, the two to start from.
    Folder(String, Option<(Root, String)>),
    /// A second look before something unusually large is backed up.
    Large(String),
    Backups(String),
    Backup(String, PathBuf),
    /// A second look before a backup that may come from elsewhere is restored.
    Strange(String, PathBuf),
    Delete(String, PathBuf),
    /// The chosen drive is not there. The question to ask again, for the machine's own drive.
    DriveMissing(PathBuf, Box<SavesAsk>),
    /// Where backups go.
    Spot,
    SpotFolder(Option<PathBuf>),
    /// The list of save places.
    List,
}

/// What the worker is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SavesAsk {
    General,
    Shelf(String),
    /// Also with places that the user added.
    Survey(String, Vec<Place>),
    Measure(String, Place),
    Folders(String, Root, String),
    Compare(String, PathBuf),
    BackUp {
        key: String,
        places: Vec<Place>,
        here: bool,
    },
    Restore {
        key: String,
        file: PathBuf,
        agreed: Vec<Place>,
        /// What is there now, as the user was shown it.
        seen: Comparison,
        here: bool,
    },
    Keep(String, PathBuf),
    Delete(String, PathBuf),
    /// Finish restores that were interrupted.
    Settle,
    /// Also without the copy from before the restore?
    GiveUp(String, bool),
    /// Put damaged notes aside.
    NewNotes,
    FetchList,
    DeclineList,
    ForgetList,
    ChooseSpot(PathBuf),
    OwnSpot,
}

impl SavesAsk {
    /// How it ends for the user if it works. A choice is not work, even if the worker has to note it.
    pub fn ending(&self) -> Ending {
        match self {
            Self::BackUp { .. } | Self::Restore { .. } | Self::Delete(..) | Self::Settle | Self::FetchList => {
                Ending::Well
            }
            _ => Ending::Quietly,
        }
    }

    /// What the user waits for, in words. `None` for what a page only looks up.
    pub fn busy(&self) -> Option<&'static str> {
        Some(match self {
            Self::General | Self::Shelf(_) | Self::Survey(..) | Self::Folders(..) | Self::Compare(..) => return None,
            Self::BackUp { .. } => "Looking at the saves",
            Self::Measure(..) => "Looking at the folder",
            Self::Restore { .. } => "Checking the backup",
            Self::Settle => "Finishing the restore",
            Self::FetchList => "Getting the list",
            _ => "One moment",
        })
    }
}

/// What a row of these pages does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Ask(SavesAsk),
    /// Tick or untick a place of this game.
    Tick(String, Place),
    /// Add this folder of the game to the places, and go back to them.
    Add(String, Place),
}

/// What the worker found out.
#[derive(Debug, Clone)]
pub enum SavesNews {
    General(Result<General, NoGeneral>),
    Shelf(String, Result<Shelf, String>),
    Survey(String, Result<Survey, String>),
    Measured(String, Found),
    Folders(String, Root, String, Result<Vec<String>, String>),
    Compared(String, PathBuf, Result<Comparison, String>),
    /// Something the user asked for is done, or did not work. With the game it changed something for.
    Done {
        key: Option<String>,
        title: String,
        text: String,
        worked: bool,
        ending: Ending,
    },
    DriveMissing(PathBuf, SavesAsk),
    /// The copy from before a restore that the user wants to give up is not there.
    CopyMissing(String, PathBuf),
}

/// What is the same for all games.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct General {
    pub list: ListState,
    pub spot: PathBuf,
    pub is_own_spot: bool,
    pub is_there: bool,
    /// Titles of games with a restore that was interrupted, by the key if the game is known.
    pub unfinished: BTreeMap<String, String>,
}

/// Why nothing can be said about saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoGeneral {
    pub why: String,
    /// It is MachineCove's own notes, and new ones would help.
    pub has_damaged_notes: bool,
}

/// What these pages know so far.
#[derive(Debug, Clone, Default)]
pub struct SavesView {
    general: Option<Result<General, NoGeneral>>,
    /// It may have changed, so it is looked up again. The old one is shown until then.
    is_old: bool,
    games: BTreeMap<String, Known>,
    /// Asked for, and not answered yet.
    pending: Vec<SavesAsk>,
}

#[derive(Debug, Clone, Default)]
struct Known {
    shelf: Option<Result<Shelf, String>>,
    survey: Option<Result<Survey, String>>,
    /// What the user ticked or unticked, for when the places are looked at again.
    ticks: BTreeMap<Place, bool>,
    folders: BTreeMap<(Root, String), Result<Vec<String>, String>>,
    compared: BTreeMap<PathBuf, Result<Comparison, String>>,
}

impl SavesView {
    /// What the open page needs and nobody asked for yet.
    pub fn wants(&mut self, page: &Page) -> Vec<SavesAsk> {
        let mut all = Vec::new();
        let known = |key: &str| self.games.get(key);
        let mut shelf = |key: &String| {
            if known(key).is_none_or(|k| k.shelf.is_none()) {
                all.push(SavesAsk::Shelf(key.clone()));
            }
        };
        match page {
            Page::Game(key) => shelf(key),
            Page::Saves(page) => match page {
                SavesPage::Game(key) | SavesPage::Backups(key) | SavesPage::Delete(key, _) => shelf(key),
                SavesPage::Choose(key) | SavesPage::Large(key) => {
                    if known(key).is_none_or(|k| k.survey.is_none()) {
                        let ticks = known(key).map(|k| k.ticks.clone()).unwrap_or_default();
                        let added = ticks.into_iter().filter(|(_, on)| *on).map(|(place, _)| place).collect();
                        all.push(SavesAsk::Survey(key.clone(), added));
                    }
                }
                SavesPage::Folder(key, at) => {
                    let at = match at {
                        Some(at) => vec![at.clone()],
                        None => vec![(Root::Proton, String::new()), (Root::Game, String::new())],
                    };
                    for (root, path) in at {
                        if known(key).is_none_or(|k| !k.folders.contains_key(&(root, path.clone()))) {
                            all.push(SavesAsk::Folders(key.clone(), root, path));
                        }
                    }
                }
                SavesPage::Backup(key, file) | SavesPage::Strange(key, file) => {
                    shelf(key);
                    let is_whole = self.backup(key, file).is_some_and(|b| b.details.is_some());
                    if is_whole && known(key).is_some_and(|k| !k.compared.contains_key(file)) {
                        all.push(SavesAsk::Compare(key.clone(), file.clone()));
                    }
                }
                _ => {}
            },
            _ => {}
        }
        if (self.general.is_none() || self.is_old) && matches!(page, Page::Main | Page::Settings | Page::Saves(_)) {
            all.push(SavesAsk::General);
        }
        let is_pending = |ask: &SavesAsk| match ask {
            SavesAsk::Survey(key, _) => self.pending.iter().any(|p| matches!(p, SavesAsk::Survey(k, _) if k == key)),
            ask => self.pending.contains(ask),
        };
        all.retain(|ask| !is_pending(ask));
        self.pending.extend(all.iter().cloned());
        all
    }

    fn answered(&mut self, ask: &SavesAsk) {
        self.pending.retain(|p| p != ask);
    }

    /// Keeps what the worker found out. `Done` and `DriveMissing` are for the window.
    pub fn hear(&mut self, news: SavesNews) {
        match news {
            SavesNews::General(general) => {
                self.answered(&SavesAsk::General);
                (self.general, self.is_old) = (Some(general), false);
            }
            SavesNews::Shelf(key, shelf) => {
                self.answered(&SavesAsk::Shelf(key.clone()));
                self.games.entry(key).or_default().shelf = Some(shelf);
            }
            SavesNews::Survey(key, survey) => {
                self.pending.retain(|p| !matches!(p, SavesAsk::Survey(k, _) if *k == key));
                let known = self.games.entry(key).or_default();
                let mut survey = survey;
                for found in survey.iter_mut().flat_map(|s| &mut s.found) {
                    found.ticked = known.ticks.get(&found.place).copied().unwrap_or(found.ticked);
                }
                known.survey = Some(survey);
            }
            SavesNews::Measured(key, found) => {
                self.games.entry(key.clone()).or_default().ticks.insert(found.place.clone(), true);
                if let Some(survey) = self.survey_mut(&key) {
                    survey.found.retain(|f| f.place != found.place);
                    survey.found.insert(0, found);
                }
            }
            SavesNews::Folders(key, root, path, inside) => {
                self.answered(&SavesAsk::Folders(key.clone(), root, path.clone()));
                self.games.entry(key).or_default().folders.insert((root, path), inside);
            }
            SavesNews::Compared(key, file, comparison) => {
                self.answered(&SavesAsk::Compare(key.clone(), file.clone()));
                self.games.entry(key).or_default().compared.insert(file, comparison);
            }
            SavesNews::Done { .. } | SavesNews::DriveMissing(..) | SavesNews::CopyMissing(..) => {}
        }
    }

    /// Something may have changed, so everything about this game is looked up again.
    pub fn forget(&mut self, key: &str) {
        self.games.remove(key);
    }

    /// The same for all games. What the user ticked stays: it did not work this time, and they may try again.
    pub fn look_again(&mut self) {
        for known in self.games.values_mut() {
            *known = Known { ticks: std::mem::take(&mut known.ticks), ..Known::default() };
        }
        self.is_old = true;
    }

    /// Before a page opens: what it shows may have changed since it was looked up, for example by playing.
    pub fn refresh(&mut self, page: &Page) {
        match page {
            Page::Game(key) => self.forget(key),
            Page::Saves(page) => {
                let (SavesPage::Choose(key) | SavesPage::Folder(key, None) | SavesPage::Backup(key, _)) = page else {
                    self.is_old = true;
                    return;
                };
                let known = self.games.entry(key.clone()).or_default();
                match page {
                    SavesPage::Choose(_) => known.survey = None,
                    SavesPage::Folder(..) => known.folders.clear(),
                    SavesPage::Backup(_, file) => drop(known.compared.remove(file)),
                    _ => {}
                }
            }
            Page::Main | Page::Settings => {}
            _ => return,
        }
        self.is_old = true;
    }

    pub fn general(&self) -> Option<&General> {
        self.general.as_ref()?.as_ref().ok()
    }

    pub fn tick(&mut self, key: &str, place: &Place) {
        let found = self.survey_mut(key).and_then(|s| s.found.iter_mut().find(|f| f.place == *place));
        if let Some(found) = found {
            found.ticked = !found.ticked;
            let on = found.ticked;
            self.games.entry(key.to_string()).or_default().ticks.insert(place.clone(), on);
        }
    }

    fn survey_mut(&mut self, key: &str) -> Option<&mut Survey> {
        self.games.get_mut(key)?.survey.as_mut()?.as_mut().ok()
    }

    fn backup(&self, key: &str, file: &Path) -> Option<&Backup> {
        self.games.get(key)?.shelf.as_ref()?.as_ref().ok()?.all.iter().find(|b| b.file == file)
    }
}

fn open(page: SavesPage) -> Act {
    Act::Open(Page::Saves(page))
}

fn ask(ask: SavesAsk) -> Act {
    Act::Saves(Do::Ask(ask))
}

pub fn back(label: &str) -> Row {
    Row::new(label, "", Act::Back)
}

pub fn page(title: impl Into<String>, text: impl Into<String>, rows: Vec<Row>) -> Sheet {
    Sheet { title: title.into(), text: text.into(), rows }
}

fn waiting(title: &str) -> Sheet {
    page(title, "Looking", vec![back("Back")])
}

/// While nothing is known about saves in general: still looking, or why not.
fn nothing_known(title: &str, view: &View) -> Sheet {
    let Some(Err(no)) = &view.saves.general else { return waiting(title) };
    let mut rows = vec![back("Back")];
    let mut text = format!("This does not work now. {}", no.why);
    if no.has_damaged_notes {
        text += "\n\nMachineCove can start new notes. Your backups stay. It forgets which folders you chose for each \
                 game, and which drive your backups go to, so choose that drive again.";
        rows.insert(0, Row::new("Start new notes", "The damaged ones are kept", ask(SavesAsk::NewNotes)));
    }
    page(title, text, rows)
}

/// Where the lamp goes when a page changes under it: it stays with what it was on, not with the number of the row. If
/// that is gone, it never goes to the switch for deleting an installer, which nobody would expect there.
pub fn lamp(old: &Sheet, at: usize, new: &Sheet) -> usize {
    // Nobody chose the way back while it was all there was.
    let lit = old.rows.get(at).filter(|row| row.act != Act::Back || old.rows.len() > 1);
    let same = lit.and_then(|lit| {
        let by_act = || new.rows.iter().position(|row| row.act == lit.act);
        let by_label = || {
            let all = new.rows.iter().enumerate().filter(|(_, row)| row.label == lit.label);
            all.map(|(i, _)| i).min_by_key(|i| i.abs_diff(at))
        };
        let is_plain = matches!(lit.act, Act::Nothing | Act::Back);
        if is_plain { by_label() } else { by_act().or_else(by_label) }
    });
    same.unwrap_or_else(|| {
        let at = at.min(new.rows.len().saturating_sub(1));
        let may_be_lit = |i: &usize| new.rows.get(*i).is_some_and(|row| !installs::deletes_installers(row));
        (0..=at).rev().find(may_be_lit).unwrap_or(at)
    })
}

/// The first few, so that a long list leaves room for the rest of the page.
pub fn first_few(all: Vec<String>, most: usize) -> String {
    let more = all.len().saturating_sub(most);
    let mut text = all.into_iter().take(most).collect::<Vec<_>>().join(", ");
    if more > 0 {
        text += &format!(" and {more} more");
    }
    text
}

/// The row on the page of a game. `None` for games without saves that MachineCove could know.
pub fn row(entry: &Entry, view: &View) -> Option<Row> {
    entry.game.as_ref()?.app_id?;
    let detail = match view.saves.games.get(&entry.key).and_then(|k| k.shelf.as_ref()) {
        _ if is_unfinished(&entry.key, view) => "A restore is not finished".into(),
        None => "Looking".into(),
        Some(Err(_)) => "The backups cannot be read".into(),
        Some(Ok(shelf)) => in_short(shelf, &view.now),
    };
    Some(Row::new("Saves", detail, open(SavesPage::Game(entry.key.clone()))))
}

/// Interrupted restores of games that have no page of their own, for the menu.
pub fn unfinished_rows(view: &View) -> Vec<Row> {
    let is_known = |key: &str| view.entries.iter().any(|e| e.key == key && row(e, view).is_some());
    let lost = view.saves.general().into_iter().flat_map(|g| &g.unfinished).filter(|(key, _)| !is_known(key));
    lost.map(|(key, title)| {
        Row::new("A restore is not finished", readable(title), open(SavesPage::Unfinished(key.clone())))
    })
    .collect()
}

pub fn settings_rows(view: &View) -> Vec<Row> {
    let general = view.saves.general();
    let unknown = || if view.saves.general.is_some() { "Cannot be told now".to_string() } else { String::new() };
    let spot = general.map_or_else(unknown, spot_in_words);
    let list = match general.map(|g| g.list) {
        None => unknown(),
        Some(ListState::There { games, fetched }) => {
            format!("{}, from {}", count(games, "game"), day(fetched, &view.now))
        }
        Some(ListState::Damaged) => "Damaged. Get it again".into(),
        Some(ListState::NeverAsked | ListState::Declined) => "Not there. It helps to find saves".into(),
    };
    vec![
        Row::new("Where save backups go", spot, open(SavesPage::Spot)),
        Row::new("List of save places", list, open(SavesPage::List)),
    ]
}

fn spot_in_words(general: &General) -> String {
    match (general.is_own_spot, general.is_there) {
        (true, _) => "This machine's own drive".into(),
        (false, true) => general.spot.display().to_string(),
        (false, false) => format!("Not there now: {}", general.spot.display()),
    }
}

fn in_short(shelf: &Shelf, now: &Zoned) -> String {
    let newest = shelf.all.iter().filter_map(|b| b.details.as_ref()).map(|d| d.time()).max();
    match (shelf.all.len(), newest) {
        (0, _) if !shelf.missing.is_empty() => "The drive with the backups is not there".into(),
        (0, _) => "No backups yet".into(),
        (n, Some(newest)) => format!("{}, newest {}", count(n, "backup"), day(newest, now)),
        (n, None) => count(n, "backup"),
    }
}

fn is_unfinished(key: &str, view: &View) -> bool {
    view.saves.general().is_some_and(|g| g.unfinished.contains_key(key))
}

pub fn count(n: usize, what: &str) -> String {
    if n == 1 { format!("1 {what}") } else { format!("{n} {what}s") }
}

/// "today", "yesterday", "28 Dec" or "28 Dec 2025".
fn day(time: SystemTime, now: &Zoned) -> String {
    let Ok(then) = jiff::Timestamp::try_from(time).map(|t| t.to_zoned(now.time_zone().clone())) else {
        return "an unknown day".into();
    };
    let yesterday = now.date().checked_sub(1.day()).ok();
    if then.date() == now.date() {
        "today".into()
    } else if Some(then.date()) == yesterday {
        "yesterday".into()
    } else if then.year() == now.year() {
        then.strftime("%-d %b").to_string()
    } else {
        then.strftime("%-d %b %Y").to_string()
    }
}

/// The same with the time of day, as this machine's clock shows it.
pub fn moment(time: SystemTime, now: &Zoned) -> String {
    let day = day(time, now);
    let clock =
        jiff::Timestamp::try_from(time).map(|t| t.to_zoned(now.time_zone().clone()).strftime("%H:%M").to_string());
    match clock {
        Ok(clock) if day.contains(' ') => format!("{day}, {clock}"),
        Ok(clock) => format!("{day} {clock}"),
        Err(_) => day,
    }
}

/// The name of a place, and the folder it is in, in the user's words.
pub fn place_in_words(place: &Place) -> (String, String) {
    let (name, inside) = name_and_folder(place);
    (readable(&name), readable(&inside))
}

/// A name from the disk or from a backup, which may hold anything, so that it cannot pass for text of ours.
pub fn readable(name: &str) -> String {
    start(name, 60)
}

/// The same with this many letters.
pub fn start(text: &str, most: usize) -> String {
    let text = shown(text);
    let start: String = text.chars().take(most).collect();
    if start.len() < text.len() { format!("{start}…") } else { text }
}

fn name_and_folder(place: &Place) -> (String, String) {
    const USER: &str = "users/steamuser/";
    let start = match place.root {
        Root::Game => "the game's own folder",
        Root::Proton => "the game's Windows folders",
    };
    if place.path.is_empty() {
        return match place.kind {
            Kind::Loose => (format!("Loose files in {start}"), String::new()),
            _ => ("The complete game folder".into(), String::new()),
        };
    }
    let path = place.path.strip_prefix(USER).unwrap_or(&place.path);
    if place.kind == Kind::Loose {
        let (above, name) = path.rsplit_once('/').unwrap_or(("", path));
        return (format!("Loose files in {name}"), above.to_string());
    }
    // "Studio/Game" says more than "Game", unless the folder above is one that all programs share.
    let shared = ["Roaming", "Local", "LocalLow", "Documents", "My Games", "Saved Games", "ProgramData", "Public"];
    let names: Vec<&str> = path.split('/').collect();
    let above = names.split_last().map(|(_, above)| above).unwrap_or_default();
    let first = above.iter().rposition(|n| shared.contains(n)).map_or(0, |at| at + 1);
    let label = names.get(first..).filter(|l| !l.is_empty()).map_or_else(|| path.to_string(), |l| l.join("/"));
    let inside = names.get(..first).map(|l| l.join("/")).filter(|l| !l.is_empty());
    (label, inside.unwrap_or_else(|| start.into()))
}

/// How far something is, in bytes.
pub fn so_far(words: &str, done: u64, all: u64) -> String {
    // Small ones are over before anybody could read this.
    if all < 10_000_000 {
        words.to_string()
    } else {
        format!("{words}, {} of {}", size_in_words(done), size_in_words(all))
    }
}

/// What is about to happen, for the user who waits.
pub fn step_in_words(step: Step, is_restore: bool) -> String {
    match step {
        Step::Looking => "Looking at the saves".into(),
        Step::Copying { done, all } if is_restore => so_far("Backing up what is there now", done, all),
        Step::Copying { done, all } => so_far("Backing up", done, all),
        Step::Checking { done, all } => so_far("Checking", done, all),
        Step::Unpacking { done, all } => so_far("Unpacking the backup", done, all),
        Step::Swapping => "Putting the saves in place".into(),
        Step::PuttingBack => "Putting back the saves from before".into(),
        Step::CleaningUp => "Clearing up".into(),
    }
}

/// What a page looks like right now. `None` if the thing it is about is gone.
pub fn sheet(at: &SavesPage, view: &View) -> Option<Sheet> {
    let find =
        |key: &str| view.entries.iter().find(|e| e.key == key && e.game.as_ref().is_some_and(|g| g.app_id.is_some()));
    let shelf = |key: &str| view.saves.games.get(key).and_then(|k| k.shelf.as_ref());
    let survey = |key: &str| view.saves.games.get(key).and_then(|k| k.survey.as_ref());
    Some(match at {
        SavesPage::Game(key) => game(find(key)?, shelf(key), view),
        SavesPage::Unfinished(key) => {
            let title = view.saves.general()?.unfinished.get(key)?;
            unfinished(format!("Saves of {}", if title.is_empty() { "a game" } else { title }), key)
        }
        SavesPage::GiveUp(key) => {
            view.saves.general()?.unfinished.get(key)?;
            page(
                "Leave it as it is?",
                "MachineCove then stops trying, and changes nothing. The copy from before the restore becomes one of your \
                 own backups, so you can restore it afterwards. Saves that were moved aside stay in the game's folders, \
                 in one named .machinecove-restore- and some letters.\n\nDo this only if finishing keeps failing.",
                vec![back("Not now"), Row::new("Leave it as it is", "", ask(SavesAsk::GiveUp(key.clone(), false)))],
            )
        }
        SavesPage::GiveUpWithout(key, copy) => {
            view.saves.general()?.unfinished.get(key)?;
            page(
                "The copy is not there",
                format!(
                    "The saves from before the restore were copied to {}. If that is on a drive, put it in and try \
                     again.\n\nYou can also go on without it. If the copy turns up later, MachineCove keeps it as one of \
                     your own backups.",
                    copy.display()
                ),
                vec![back("Not now"), Row::new("Go on without it", "", ask(SavesAsk::GiveUp(key.clone(), true)))],
            )
        }
        SavesPage::Choose(key) => choose(find(key)?, survey(key), view),
        SavesPage::Folder(key, at) => folder(find(key)?, at.as_ref(), view),
        SavesPage::Large(key) => large(find(key)?, survey(key)?.as_ref().ok()?),
        SavesPage::Backups(key) => backups(find(key)?, shelf(key), view),
        SavesPage::Backup(key, file) => {
            find(key)?;
            match shelf(key) {
                Some(_) => backup(key, view.saves.backup(key, file)?, view),
                None => waiting("Backup"),
            }
        }
        SavesPage::Strange(key, file) => strange(key, view.saves.backup(key, file)?, view)?,
        SavesPage::Delete(key, file) => {
            find(key)?;
            let backup = view.saves.backup(key, file)?;
            let name = named(backup, &view.now);
            let row = Row::new("Delete it", "", ask(SavesAsk::Delete(key.clone(), file.clone())));
            page(
                "Delete this save backup?",
                format!("The one from {name}. The game's saves stay as they are."),
                vec![back("Keep it"), row],
            )
        }
        SavesPage::DriveMissing(path, again) => {
            let path = path.display();
            let (text, label) = if matches!(**again, SavesAsk::Restore { .. }) {
                (
                    format!(
                        "Before it restores, MachineCove copies the present saves to {path}. Put the drive in and try \
                         again, or keep that copy on this machine's own drive."
                    ),
                    "Restore, and keep the copy here",
                )
            } else {
                (
                    format!(
                        "Save backups go to {path}. Put the drive in and try again, or use this machine's own drive."
                    ),
                    "Back up to this machine",
                )
            };
            page(
                "The drive is not there",
                text,
                vec![Row::new(label, "Only this once", ask((**again).clone())), back("Not now")],
            )
        }
        SavesPage::Spot => spot(view),
        SavesPage::SpotFolder(at) => spot_folder(at.as_deref()),
        SavesPage::List => list(view),
    })
}

fn game(entry: &Entry, shelf: Option<&Result<Shelf, String>>, view: &View) -> Sheet {
    let (title, key) = (format!("Saves of {}", entry.title), || entry.key.clone());
    let Some(general) = view.saves.general() else { return nothing_known(&title, view) };
    if general.unfinished.contains_key(&entry.key) {
        return unfinished(title, &entry.key);
    }
    if general.list == ListState::NeverAsked {
        return offer();
    }
    let mut rows = vec![Row::new("Back up now", "You see what was found first", open(SavesPage::Choose(key())))];
    let text = match shelf {
        None => "Looking for backups".into(),
        Some(Err(e)) => format!("The backups cannot be read. {e}"),
        Some(Ok(shelf)) => {
            if !shelf.all.is_empty() {
                rows.push(Row::new("Restore a backup", in_short(shelf, &view.now), open(SavesPage::Backups(key()))));
            }
            let text = if shelf.all.is_empty() { "There are no save backups of this game yet." } else { "" };
            format!("{text}{}", missing(shelf)).trim().to_string()
        }
    };
    rows.push(back("Back"));
    page(title, text, rows)
}

fn unfinished(title: String, key: &str) -> Sheet {
    page(
        title,
        "A restore was interrupted. The saves from before it are kept, but they may not be in place. Close the game, put \
         in any drive it needs, and let MachineCove finish this first.",
        vec![
            Row::new("Finish it now", "", ask(SavesAsk::Settle)),
            Row::new("Leave it as it is", "If it can never be finished", open(SavesPage::GiveUp(key.into()))),
            back("Not now"),
        ],
    )
}

fn missing(shelf: &Shelf) -> String {
    match shelf.missing.as_slice() {
        [] => String::new(),
        all => {
            let all: Vec<String> = all.iter().map(|p| p.display().to_string()).collect();
            format!("\nThere may be more in a place that is not there now: {}", all.join(", "))
        }
    }
}

fn about_list() -> String {
    "The list says where thousands of games keep their saves. The Ludusavi project makes it from PCGamingWiki. It comes \
     from raw.githubusercontent.com and is about 2.5 MB. No game titles are sent."
        .into()
}

/// Asked once, before the first backup.
fn offer() -> Sheet {
    let text = format!("{}\n\nWithout it, MachineCove looks in the usual folders, and you choose.", about_list());
    page(
        "Get the list of save places?",
        text,
        vec![
            Row::new("Get the list", "Downloads it now", ask(SavesAsk::FetchList)),
            Row::new("Not now", "It stays in the settings", ask(SavesAsk::DeclineList)),
        ],
    )
}

fn list(view: &View) -> Sheet {
    let title = "List of save places";
    let Some(general) = view.saves.general() else { return nothing_known(title, view) };
    let (text, get) = match general.list {
        ListState::There { games, fetched } => {
            (format!("{}, from {}. ", count(games, "game"), day(fetched, &view.now)), "Get the newest one")
        }
        ListState::Damaged => ("The list cannot be read. ".into(), "Get it again"),
        ListState::NeverAsked | ListState::Declined => (String::new(), "Get the list"),
    };
    let mut rows = vec![Row::new(get, "Downloads it now", ask(SavesAsk::FetchList))];
    if matches!(general.list, ListState::There { .. } | ListState::Damaged) {
        rows.push(Row::new("Delete the list", "Save backups stay", ask(SavesAsk::ForgetList)));
    }
    rows.push(back("Back"));
    page(title, format!("{text}{}", about_list()), rows)
}

fn ticked(survey: &Survey) -> Vec<&Found> {
    survey.found.iter().filter(|f| f.ticked).collect()
}

/// Whether to ask if this is really meant.
fn is_unusual(found: &Found) -> bool {
    found.is_huge() || found.place.root == Root::Game && found.place.path.is_empty()
}

fn back_up(entry: &Entry, survey: &Survey) -> Act {
    let places = ticked(survey).iter().map(|f| f.place.clone()).collect();
    ask(SavesAsk::BackUp { key: entry.key.clone(), places, here: false })
}

fn contents(files: usize, bytes: u64, newest: Option<SystemTime>, now: &Zoned) -> String {
    match newest {
        Some(newest) => format!("{}, {}, newest {}", count(files, "file"), size_in_words(bytes), moment(newest, now)),
        None => "Empty now".into(),
    }
}

fn choose(entry: &Entry, survey: Option<&Result<Survey, String>>, view: &View) -> Sheet {
    let title = format!("Back up {}", entry.title);
    let survey = match survey {
        None => return page(title, "Looking for saves", vec![back("Back")]),
        Some(Err(e)) => return page(title, format!("The saves could not be looked for. {e}"), vec![back("Back")]),
        Some(Ok(survey)) => survey,
    };
    let mut text = match &survey.basis {
        Basis::Remembered => "Ticked is what you chose last time.".to_string(),
        Basis::Listed(name) if *name == entry.title => "Ticked is where the list says that this game saves.".into(),
        Basis::Listed(name) => format!("Ticked is where the list says that \"{name}\" saves."),
        Basis::Unsure(doubt) => {
            let why = match doubt {
                Doubt::NoList => "There is no list of save places here",
                Doubt::NotListed => "The list does not know this game",
                Doubt::Several => "The list has more than one game with this title",
                Doubt::NothingThere => "The list knows this game, but nothing is where it says",
            };
            let next = if survey.found.is_empty() && survey.registry == Registry::Only {
                ""
            } else if survey.found.is_empty() {
                "No likely folder was found. Start the game once and save, or choose a folder yourself."
            } else {
                "Tick the folders that hold the saves."
            };
            if survey.registry == Registry::Only {
                next.to_string()
            } else {
                format!("MachineCove is not sure where the saves are. {why}. {next}")
            }
        }
    };
    match survey.registry {
        Registry::Nothing => {}
        Registry::Too => text += "\nA part of the saves is in the Windows registry, which cannot be backed up.",
        Registry::Only => {
            let first = "This game keeps its saves in the Windows registry, which MachineCove cannot back up.";
            text = format!("{first} {text}").trim().to_string();
        }
    }
    let ticked = ticked(survey);
    let links: BTreeSet<&(Root, String)> = ticked.iter().flat_map(|f| &f.skipped).collect();
    if !links.is_empty() {
        let names = links.iter().map(|(_, path)| readable(path.rsplit('/').next().unwrap_or(path))).collect();
        text += &format!(
            "\nNot in the backup, because MachineCove does not follow links: {}. The real saves may be behind them.",
            first_few(names, 3)
        );
    }
    let mut rows = Vec::new();
    if !ticked.is_empty() {
        let act = if ticked.iter().any(|f| is_unusual(f)) {
            open(SavesPage::Large(entry.key.clone()))
        } else {
            back_up(entry, survey)
        };
        let to = view.saves.general().map(spot_in_words).unwrap_or_default();
        rows.push(Row::new(format!("Back up {}", count(ticked.len(), "place")), format!("To: {to}"), act));
    }
    for found in &survey.found {
        let (name, inside) = place_in_words(&found.place);
        let new = if found.is_new { "New. " } else { "" };
        let holds = match found.newest {
            Some(newest) => format!("{}, {}", size_in_words(found.bytes), moment(newest, &view.now)),
            None => "Empty now".into(),
        };
        let inside = if inside.is_empty() { inside } else { format!(", in {inside}") };
        let act = Act::Saves(Do::Tick(entry.key.clone(), found.place.clone()));
        rows.push(Row::switch(name, format!("{new}{holds}{inside}"), found.ticked, act));
    }
    rows.push(Row::new("Choose a folder", "", open(SavesPage::Folder(entry.key.clone(), None))));
    page(title, text, rows)
}

fn large(entry: &Entry, survey: &Survey) -> Sheet {
    let lines: Vec<String> = ticked(survey)
        .into_iter()
        .filter(|f| is_unusual(f))
        .map(|f| format!("{}: {}, {}", place_in_words(&f.place).0, count(f.files, "file"), size_in_words(f.bytes)))
        .collect();
    page(
        "Is this the right folder?",
        format!(
            "{}\n\nThis is more than saves usually are. The backup may take long and need much space.",
            lines.join("\n")
        ),
        vec![back("Choose again"), Row::new("Back it up", "", back_up(entry, survey))],
    )
}

fn folder(entry: &Entry, at: Option<&(Root, String)>, view: &View) -> Sheet {
    let (key, title) = (entry.key.clone(), "Where are the saves?");
    let known = view.saves.games.get(&key);
    let inside = |root: Root, path: &str| known.and_then(|k| k.folders.get(&(root, path.to_string())));
    let unread = |e: &str| page(title, format!("The folders could not be looked at. {e}"), vec![back("Back")]);
    let go = |root: Root, path: String| open(SavesPage::Folder(key.clone(), Some((root, path))));
    let Some((root, path)) = at else {
        let (Some(proton), Some(own)) = (inside(Root::Proton, ""), inside(Root::Game, "")) else {
            return waiting(title);
        };
        let (proton, own) = match (proton, own) {
            (Ok(proton), Ok(own)) => (proton, own),
            (Err(e), _) | (_, Err(e)) => return unread(e),
        };
        let mut rows = Vec::new();
        if !proton.is_empty() {
            let user = "users/steamuser".to_string();
            rows.push(Row::new(
                "Documents, AppData and so on",
                "The Windows folders of this game",
                go(Root::Proton, user),
            ));
            rows.push(Row::new("All of its drive C", "For unusual places", go(Root::Proton, String::new())));
        }
        if !own.is_empty() || entry.game.as_ref().is_some_and(|g| g.exe.as_ref() != Some(&g.place)) {
            rows.push(Row::new("The game's own folder", &entry.key, go(Root::Game, String::new())));
        }
        rows.push(back("Back"));
        let text = if proton.is_empty() { "Proton has no data for this game yet. Start it once first." } else { "" };
        return page(title, text, rows);
    };
    let name = path.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(match root {
        Root::Proton => "Drive C",
        Root::Game => "The game's own folder",
    });
    let all = match inside(*root, path) {
        None => return waiting(name),
        Some(Err(e)) => return unread(e),
        Some(Ok(all)) => all,
    };
    let mut rows = Vec::new();
    // All of drive C would be mostly Windows itself.
    if *root == Root::Game || !path.is_empty() {
        let place = chosen_folder(*root, path);
        rows.push(Row::new(
            "Use this folder",
            count(all.len(), "folder") + " inside",
            Act::Saves(Do::Add(key.clone(), place)),
        ));
    }
    rows.extend(all.iter().map(|name| {
        let path = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
        Row::new(readable(name), "", go(*root, path))
    }));
    if rows.is_empty() {
        rows.push(back("Back"));
    }
    page(readable(name), shown(path), rows)
}

fn kind(sort: Sort) -> &'static str {
    match sort {
        Sort::Own => "",
        Sort::Safety => "Made before a restore",
        Sort::Found => "Found after an interrupted restore",
    }
}

fn named(backup: &Backup, now: &Zoned) -> String {
    let file = || backup.file.file_name().unwrap_or_default().to_string_lossy().into_owned();
    backup.details.as_ref().map_or_else(file, |d| moment(d.time(), now))
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map(|c| c.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

fn backups(entry: &Entry, shelf: Option<&Result<Shelf, String>>, view: &View) -> Sheet {
    let title = format!("Backups of {}", entry.title);
    let shelf = match shelf {
        None => return waiting(&title),
        Some(Err(e)) => return page(title, format!("The backups cannot be read. {e}"), vec![back("Back")]),
        Some(Ok(shelf)) => shelf,
    };
    let total = shelf.all.iter().map(|b| b.bytes).fold(0, u64::saturating_add);
    let text = format!(
        "They take {} on the drive. The 5 newest copies from before a restore are kept, and your own stay until you delete them.{}",
        size_in_words(total),
        missing(shelf)
    );
    let mut rows: Vec<Row> = shelf
        .all
        .iter()
        .map(|b| {
            let detail = match &b.details {
                Some(d) => {
                    let detail = format!("{}, {}", count(d.files.len(), "file"), size_in_words(d.bytes()));
                    if b.sort == Sort::Own { detail } else { format!("{detail}. {}", kind(b.sort)) }
                }
                None => "Damaged, or from a newer version".into(),
            };
            Row::new(capital(&named(b, &view.now)), detail, open(SavesPage::Backup(entry.key.clone(), b.file.clone())))
        })
        .collect();
    rows.push(back("Back"));
    page(title, text, rows)
}

fn places_in_words(places: &[Place]) -> String {
    first_few(places.iter().map(|p| place_in_words(p).0).collect::<BTreeSet<_>>().into_iter().collect(), 3)
}

fn restore(key: &str, backup: &Backup, seen: &Comparison) -> Act {
    let agreed = backup.details.as_ref().map(|d| d.places.clone()).unwrap_or_default();
    ask(SavesAsk::Restore { key: key.into(), file: backup.file.clone(), agreed, seen: seen.clone(), here: false })
}

fn backup(key: &str, backup: &Backup, view: &View) -> Sheet {
    let title = capital(&named(backup, &view.now));
    let file = || backup.file.clone();
    let delete = Row::new("Delete", "Asks again", open(SavesPage::Delete(key.into(), file())));
    let Some(details) = &backup.details else {
        let text = "This backup cannot be read. It is damaged, or a newer version of MachineCove made it.";
        return page(title, text, vec![back("Back"), delete]);
    };
    let mut text =
        format!("In the backup: {}.", contents(details.files.len(), details.bytes(), details.newest(), &view.now));
    if details.skipped > 0 {
        text += &format!("\nWithout {} that it could not hold.", count(details.skipped, "link"));
    }
    let mut rows = Vec::new();
    let known = view.saves.games.get(key);
    match known.and_then(|k| k.compared.get(&backup.file)) {
        // The row is there from the start, or it would slide under the lamp when the answer comes.
        None => {
            text += "\n\nLooking at what is there now";
            rows.push(Row::new(RESTORE, "Looking", Act::Nothing));
        }
        Some(Err(e)) => {
            text += &format!("\n\nWhat is there now could not be looked at. {}", readable_text(e));
            rows.push(Row::new(RESTORE, "Not possible now", Act::Nothing));
        }
        Some(Ok(now)) => {
            if now.files == 0 {
                text += "\n\nThere is nothing in these places now, so no copy is made first.";
            } else {
                let there = contents(now.files, now.bytes, now.newest, &view.now);
                text += &format!("\n\nThere now: {there}. It is backed up first, and then replaced.");
            }
            if now.is_newer {
                text += "\nWhat is there now is newer than this backup.";
            }
            let shared = view.entries.iter().find(|e| e.key == key).and_then(|e| e.game.as_ref());
            if let Some(names) = shared.map(|g| &g.shared_by).filter(|n| n.len() > 1) {
                let (last, first) = names.split_last().map(|(l, f)| (l.as_str(), f.join(", "))).unwrap_or_default();
                text += &format!("\n{first} and {last} share these saves. Restoring changes them for all of them.");
            }
            let shelf = known.and_then(|k| k.shelf.as_ref()).and_then(|s| s.as_ref().ok());
            let going: Vec<&Backup> =
                shelf.iter().flat_map(|s| &s.all).filter(|b| now.surplus.contains(&b.file)).collect();
            for old in &going {
                text +=
                    &format!("\nAfterwards, the copy from {} is deleted, as the oldest one.", named(old, &view.now));
            }
            let act = if now.unfamiliar.is_empty() {
                restore(key, backup, now)
            } else {
                open(SavesPage::Strange(key.into(), file()))
            };
            rows.push(Row::new(RESTORE, "", act));
            for old in going {
                let act = ask(SavesAsk::Keep(key.into(), old.file.clone()));
                rows.push(Row::new(
                    format!("Keep the copy from {}", named(old, &view.now)),
                    "It becomes one of your own",
                    act,
                ));
            }
        }
    }
    if backup.sort == Sort::Safety {
        let act = ask(SavesAsk::Keep(key.into(), file()));
        rows.push(Row::new("Keep this one", "It is never deleted by itself then", act));
    }
    text += &format!("\n\nPlaces: {}", places_in_words(&details.places));
    rows.push(delete);
    rows.push(back("Back"));
    page(title, text, rows)
}

const RESTORE: &str = "Restore this backup";

/// What went wrong, cut to what a page has room for.
pub fn readable_text(e: &str) -> String {
    let start: String = e.chars().take(200).collect();
    if start.len() < e.len() { format!("{start}…") } else { start }
}

/// The places in a backup are its own claim. If nothing here confirms them, the user has to.
fn strange(key: &str, backup: &Backup, view: &View) -> Option<Sheet> {
    let now = view.saves.games.get(key)?.compared.get(&backup.file)?.as_ref().ok()?;
    // The widest ones first, because a page has room for a few only.
    let mut places: Vec<&Place> = now.unfamiliar.iter().collect();
    places.sort_by_key(|p| (p.path.split('/').filter(|n| !n.is_empty()).count(), p.root == Root::Proton));
    let mut lines: Vec<String> = places
        .iter()
        .take(4)
        .map(|p| {
            let (name, inside) = place_in_words(p);
            if inside.is_empty() { name } else { format!("{name}, in {inside}") }
        })
        .collect();
    if places.len() > lines.len() {
        lines.push(format!("and {} more", places.len() - lines.len()));
    }
    let text = format!(
        "A backup from somebody else could hold harmful programs. Go on only if you made this one yourself.\n\nIt replaces \
         files in places that you have not chosen here before, which is normal after setting up this machine anew:\n{}",
        lines.join("\n")
    );
    Some(page(
        "Did you make this backup?",
        text,
        vec![back("Do not restore it"), Row::new("Restore it", "", restore(key, backup, now))],
    ))
}

fn spot(view: &View) -> Sheet {
    let title = "Where save backups go";
    let Some(general) = view.saves.general() else { return nothing_known(title, view) };
    let mut rows = vec![Row::pick("This machine's own drive", "", general.is_own_spot, ask(SavesAsk::OwnSpot))];
    if !general.is_own_spot {
        let name = if general.is_there { "The drive you chose" } else { "The drive you chose is not there" };
        rows.push(Row::pick(name, general.spot.display().to_string(), true, Act::Nothing));
    }
    rows.push(Row::new("Choose another drive", "Such as an SD card", open(SavesPage::SpotFolder(None))));
    rows.push(back("Back"));
    page(title, "Backups that exist already stay where they are, and can still be restored.", rows)
}

fn spot_folder(at: Option<&Path>) -> Sheet {
    let go = |p: PathBuf| open(SavesPage::SpotFolder(Some(p)));
    let Some(at) = at else {
        let mut rows: Vec<Row> = crate::menu::drives()
            .into_iter()
            .map(|p| Row::new(crate::session::name(&p), p.display().to_string(), go(p)))
            .collect();
        let text = if rows.is_empty() { "No SD card or other drive was found." } else { "" };
        rows.push(back("Back"));
        return page("Which drive?", text, rows);
    };
    let mut rows =
        vec![Row::new("Use this folder", "Makes \"MachineCove saves\" in it", ask(SavesAsk::ChooseSpot(at.into())))];
    rows.extend(crate::menu::subfolders(at).into_iter().map(|p| Row::new(crate::session::name(&p), "", go(p))));
    page(crate::session::name(at), at.display().to_string(), rows)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::covers::Source;
    use crate::menu::{self, Mark};
    use crate::session::{Game, State};
    use machinecove_engine::art::Look;
    use machinecove_engine::plan::Launch;
    use machinecove_engine::saves::store::Details;
    use std::time::{Duration, UNIX_EPOCH};

    const KEY: &str = "/games/Ox";

    fn key() -> String {
        KEY.into()
    }

    fn now() -> Zoned {
        "2026-12-31T14:30:00[UTC]".parse().unwrap()
    }

    fn at(text: &str) -> SystemTime {
        text.parse::<Zoned>().unwrap().timestamp().into()
    }

    fn entry() -> Entry {
        Entry {
            key: key(),
            title: "Ox".into(),
            about: String::new(),
            source: Source::None,
            state: State::Managed,
            ticked: true,
            game: Some(Game {
                place: KEY.into(),
                exe: Some("/games/Ox/ox.exe".into()),
                programs: vec![],
                tool: String::new(),
                launch: Launch::default(),
                look: Look::default(),
                app_id: Some(7),
                shared_by: vec!["Captain".into()],
            }),
            offer: None,
            install: None,
        }
    }

    fn general() -> General {
        General {
            list: ListState::There { games: 12_446, fetched: at("2026-12-28T10:00:00[UTC]") },
            spot: "/data/saves".into(),
            is_own_spot: true,
            is_there: true,
            unfinished: BTreeMap::new(),
        }
    }

    fn folder_at(path: &str) -> Place {
        chosen_folder(Root::Proton, path)
    }

    fn found(path: &str, ticked: bool) -> Found {
        let newest = Some(at("2026-12-30T08:05:00[UTC]"));
        Found { place: folder_at(path), files: 3, bytes: 1_400_000, newest, ticked, is_new: false, skipped: vec![] }
    }

    fn survey(basis: Basis, found: Vec<Found>) -> Survey {
        Survey { basis, found, registry: Registry::Nothing }
    }

    /// As they come from the disk, because nothing else can make them up.
    fn details(made: &str) -> Details {
        let made = at(made).duration_since(UNIX_EPOCH).unwrap().as_secs();
        let file = format!(
            r#"{{"root":"proton","path":"users/steamuser/AppData/Roaming/Ox/a.sav","size":2000000,"seconds":{made},"nanos":0,"mode":420,"sha256":""}}"#
        );
        let place = r#"{"root":"proton","path":"users/steamuser/AppData/Roaming/Ox","kind":"folder"}"#;
        let text = format!(
            r#"{{"version":1,"app_id":7,"title":"Ox","account":22,"made":{made},"places":[{place}],"folders":[],"files":[{file}],"skipped":0}}"#
        );
        serde_json::from_str(&text).unwrap()
    }

    fn stored(name: &str, sort: Sort, made: Option<&str>) -> Backup {
        Backup { file: name.into(), sort, bytes: 1_000_000, details: made.map(details) }
    }

    fn shelf() -> Shelf {
        Shelf {
            all: vec![
                stored("/b/own", Sort::Own, Some("2026-12-31T14:05:00[UTC]")),
                stored("/b/safety", Sort::Safety, Some("2026-12-30T09:00:00[UTC]")),
                stored("/b/broken", Sort::Own, None),
            ],
            missing: vec![],
        }
    }

    fn comparison() -> Comparison {
        let newest = Some(at("2026-12-31T14:20:00[UTC]"));
        Comparison { files: 2, bytes: 3_000_000, newest, is_newer: false, surplus: vec![], unfamiliar: vec![] }
    }

    fn view() -> View {
        let mut view = View { entries: vec![entry()], now: now(), ..View::default() };
        view.saves.hear(SavesNews::General(Ok(general())));
        view.saves.hear(SavesNews::Shelf(key(), Ok(shelf())));
        view
    }

    fn show(page: SavesPage, view: &View) -> Sheet {
        sheet(&page, view).unwrap()
    }

    fn labels(sheet: &Sheet) -> Vec<&str> {
        sheet.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn asks(sheet: &Sheet) -> Vec<&SavesAsk> {
        sheet.rows.iter().filter_map(|r| if let Act::Saves(Do::Ask(ask)) = &r.act { Some(ask) } else { None }).collect()
    }

    fn compared(change: impl FnOnce(&mut Comparison)) -> View {
        let (mut view, mut comparison) = (view(), comparison());
        change(&mut comparison);
        view.saves.hear(SavesNews::Compared(key(), "/b/own".into(), Ok(comparison)));
        view
    }

    fn surveyed(survey: Survey) -> View {
        let mut view = view();
        view.saves.hear(SavesNews::Survey(key(), Ok(survey)));
        view
    }

    #[test]
    fn times_are_told_as_people_do() {
        for (time, words) in [
            ("2026-12-31T00:05:00[UTC]", "today 00:05"),
            ("2026-12-30T23:59:00[UTC]", "yesterday 23:59"),
            ("2026-12-28T14:05:00[UTC]", "28 Dec, 14:05"),
            ("2025-12-31T14:05:00[UTC]", "31 Dec 2025, 14:05"),
            ("2027-01-01T01:00:00[UTC]", "1 Jan 2027, 01:00"),
        ] {
            assert_eq!(moment(at(time), &now()), words);
        }
        // By this machine's clock, not by that of the backup.
        let there = "2026-12-31T01:00:00[Europe/Berlin]".parse().unwrap();
        assert_eq!(moment(at("2026-12-30T23:30:00[UTC]"), &there), "today 00:30");
        assert_eq!(moment(UNIX_EPOCH - Duration::from_secs(60), &now()), "31 Dec 1969, 23:59");
    }

    #[test]
    fn places_have_names_that_can_be_told_apart() {
        let words = |root, path: &str, kind| place_in_words(&Place { root, path: path.into(), kind });
        let pair = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(
            words(Root::Proton, "users/steamuser/AppData/LocalLow/Studio/Ox", Kind::Pattern),
            pair("Studio/Ox", "AppData/LocalLow")
        );
        assert_eq!(
            words(Root::Proton, "users/steamuser/Documents/My Games/Ox", Kind::Folder),
            pair("Ox", "Documents/My Games")
        );
        assert_eq!(words(Root::Proton, "users/steamuser/Documents", Kind::Loose), pair("Loose files in Documents", ""));
        assert_eq!(words(Root::Game, "Saves/*.sav", Kind::Pattern), pair("Saves/*.sav", "the game's own folder"));
        assert_eq!(words(Root::Game, "", Kind::Folder).0, "The complete game folder");
        assert_eq!(
            words(Root::Proton, "users/steamuser/Documents", Kind::Folder),
            pair("Documents", "the game's Windows folders")
        );
    }

    #[test]
    fn only_games_with_a_number_have_saves() {
        let mut view = view();
        assert_eq!(row(&view.entries[0], &view).unwrap().detail, "3 backups, newest today");
        view.entries[0].game.as_mut().unwrap().app_id = None;
        assert!(row(&view.entries[0], &view).is_none());
        assert_eq!(sheet(&SavesPage::Game(key()), &view), None);
        view.entries[0].game = None;
        assert!(row(&view.entries[0], &view).is_none());
    }

    #[test]
    fn every_page_has_a_row_to_choose_whatever_is_known() {
        let mut views = vec![view(), compared(|_| {}), surveyed(survey(Basis::Remembered, vec![found("x", true)]))];
        views.push(View { entries: vec![entry()], now: now(), ..View::default() });
        let mut failed = view();
        failed.saves.hear(SavesNews::Shelf(key(), Err("no".into())));
        failed.saves.hear(SavesNews::Survey(key(), Err("no".into())));
        views.push(failed);
        for view in &views {
            for page in [
                SavesPage::Game(key()),
                SavesPage::Choose(key()),
                SavesPage::Folder(key(), None),
                SavesPage::Folder(key(), Some((Root::Game, "Saves".into()))),
                SavesPage::Large(key()),
                SavesPage::Backups(key()),
                SavesPage::Backup(key(), "/b/own".into()),
                SavesPage::Backup(key(), "/b/broken".into()),
                SavesPage::Strange(key(), "/b/own".into()),
                SavesPage::Delete(key(), "/b/own".into()),
                SavesPage::DriveMissing("/card".into(), Box::new(SavesAsk::OwnSpot)),
                SavesPage::Spot,
                SavesPage::SpotFolder(None),
                SavesPage::List,
            ] {
                // A page whose subject is gone closes itself.
                if let Some(sheet) = sheet(&page, view) {
                    assert!(!sheet.rows.is_empty() && !sheet.title.is_empty(), "{page:?}");
                }
            }
        }
    }

    #[test]
    fn the_list_is_only_fetched_after_a_yes() {
        let mut v = view();
        v.saves.hear(SavesNews::General(Ok(General { list: ListState::NeverAsked, ..general() })));
        let offer = show(SavesPage::Game(key()), &v);
        assert_eq!(asks(&offer), [&SavesAsk::FetchList, &SavesAsk::DeclineList]);
        for words in ["raw.githubusercontent.com", "Ludusavi", "PCGamingWiki", "2.5 MB", "No game titles are sent"] {
            assert!(offer.text.contains(words), "{words}");
        }
        v.saves.hear(SavesNews::General(Ok(General { list: ListState::Declined, ..general() })));
        assert_eq!(labels(&show(SavesPage::Game(key()), &v)), ["Back up now", "Restore a backup", "Back"]);
        // Looking something up never means a download.
        for page in [
            Page::Main,
            Page::Settings,
            Page::Game(key()),
            Page::Saves(SavesPage::Choose(key())),
            Page::Saves(SavesPage::List),
        ] {
            let mut fresh = SavesView::default();
            assert!(fresh.wants(&page).iter().all(|a| a.busy().is_none()), "{page:?}");
        }
    }

    #[test]
    fn when_unsure_nothing_can_be_backed_up_before_something_is_ticked() {
        let mut v =
            surveyed(survey(Basis::Unsure(Doubt::NotListed), vec![found("users/steamuser/AppData/Roaming/Ox", false)]));
        let s = show(SavesPage::Choose(key()), &v);
        assert!(s.text.contains("not sure") && s.text.contains("does not know this game"), "{}", s.text);
        assert_eq!((labels(&s), asks(&s).len()), (vec!["Ox", "Choose a folder"], 0));
        assert_eq!(s.rows[0].detail, "1.4 MB, yesterday 08:05, in AppData/Roaming");
        assert_eq!(s.rows[0].mark, Mark::Switch(false));
        let Act::Saves(Do::Tick(k, place)) = &s.rows[0].act else { panic!() };
        v.saves.tick(k, place);
        let s = show(SavesPage::Choose(key()), &v);
        assert_eq!(labels(&s), ["Back up 1 place", "Ox", "Choose a folder"]);
        let ask = SavesAsk::BackUp { key: key(), places: vec![place.clone()], here: false };
        assert_eq!(asks(&s), [&ask]);
    }

    #[test]
    fn unusually_large_places_are_asked_about() {
        let huge = Found { bytes: 34_000_000_000, ..found("users/steamuser/AppData/Roaming/Ox", true) };
        let whole = Found { place: chosen_folder(Root::Game, ""), ..found("", true) };
        for one in [huge, whole] {
            let v = surveyed(survey(Basis::Remembered, vec![one]));
            let s = show(SavesPage::Choose(key()), &v);
            assert_eq!((asks(&s).len(), &s.rows[0].act), (0, &open(SavesPage::Large(key()))));
            let s = show(SavesPage::Large(key()), &v);
            assert_eq!((labels(&s), asks(&s).len()), (vec!["Choose again", "Back it up"], 1));
        }
    }

    #[test]
    fn what_cannot_be_backed_up_is_said() {
        let mut one = survey(Basis::Listed("Ox".into()), vec![found("a", true)]);
        one.registry = Registry::Too;
        let link = |name: &str| (Root::Proton, format!("users/steamuser/Documents/Ox/{name}"));
        one.found[0].skipped = vec![link("Saves"), link("more")];
        one.found.push(Found { skipped: vec![link("unticked")], ..found("b", false) });
        let s = show(SavesPage::Choose(key()), &surveyed(one.clone()));
        assert!(s.text.contains("Windows registry") && s.text.contains("links: Saves, more. The"), "{}", s.text);
        (one.registry, one.found) = (Registry::Only, vec![]);
        one.basis = Basis::Unsure(Doubt::NothingThere);
        let s = show(SavesPage::Choose(key()), &surveyed(one));
        assert!(s.text.contains("cannot back up") && !s.text.contains("Start the game"), "{}", s.text);
    }

    #[test]
    fn a_restore_says_what_it_does_before_it_is_offered() {
        let page = || SavesPage::Backup(key(), "/b/own".into());
        let s = show(page(), &view());
        assert!(asks(&s).is_empty() && s.text.contains("Looking at what is there now"), "not before it was compared");

        let s = show(page(), &compared(|_| {}));
        assert_eq!(labels(&s), ["Restore this backup", "Delete", "Back"]);
        assert!(s.text.contains("There now: 2 files, 3.0 MB, newest today 14:20. It is backed up first"), "{}", s.text);
        assert!(!s.text.contains("newer than"));
        let SavesAsk::Restore { agreed, here: false, .. } = asks(&s)[0] else { panic!() };
        assert_eq!(*agreed, [folder_at("users/steamuser/AppData/Roaming/Ox")]);

        assert!(show(page(), &compared(|c| c.is_newer = true)).text.contains("newer than this backup"));
        assert!(show(page(), &compared(|c| c.files = 0)).text.contains("no copy is made"));
        let mut v = compared(|_| {});
        v.entries[0].game.as_mut().unwrap().shared_by = vec!["Captain".into(), "Mate".into(), "Cook".into()];
        assert!(show(page(), &v).text.contains("Captain, Mate and Cook share these saves"));

        let s = show(page(), &compared(|c| c.surplus = vec!["/b/safety".into()]));
        assert!(s.text.contains("the copy from yesterday 09:00 is deleted"), "{}", s.text);
        assert_eq!(s.rows[1].act, ask(SavesAsk::Keep(key(), "/b/safety".into())));
    }

    #[test]
    fn a_backup_for_unknown_places_needs_a_second_yes() {
        let place = folder_at("users/steamuser/AppData/Roaming/Ox");
        let v = compared(|c| c.unfamiliar = vec![place]);
        let s = show(SavesPage::Backup(key(), "/b/own".into()), &v);
        assert_eq!((asks(&s).len(), &s.rows[0].act), (0, &open(SavesPage::Strange(key(), "/b/own".into()))));
        let s = show(SavesPage::Strange(key(), "/b/own".into()), &v);
        assert!(s.text.contains("Ox, in AppData/Roaming") && s.text.contains("harmful"), "{}", s.text);
        assert_eq!((&s.rows[0].act, asks(&s).len()), (&Act::Back, 1));
    }

    #[test]
    fn copies_from_before_a_restore_can_be_kept_and_damaged_ones_only_deleted() {
        let v = view();
        let s = show(SavesPage::Backup(key(), "/b/safety".into()), &v);
        assert_eq!(asks(&s), [&SavesAsk::Keep(key(), "/b/safety".into())]);
        let s = show(SavesPage::Backup(key(), "/b/broken".into()), &v);
        assert_eq!((labels(&s), asks(&s).len()), (vec!["Back", "Delete"], 0));
        let s = show(SavesPage::Delete(key(), "/b/broken".into()), &v);
        assert_eq!((labels(&s), &s.rows[0].act), (vec!["Keep it", "Delete it"], &Act::Back));
        let s = show(SavesPage::Backups(key()), &v);
        assert_eq!(labels(&s), ["Today 14:05", "Yesterday 09:00", "Broken", "Back"]);
        assert!(s.rows[1].detail.ends_with("Made before a restore"));
    }

    #[test]
    fn an_unfinished_restore_comes_first_and_only_for_its_game() {
        let mut v = view();
        v.saves.hear(SavesNews::General(Ok(General { unfinished: [(key(), "Ox".into())].into(), ..general() })));
        let s = show(SavesPage::Game(key()), &v);
        assert_eq!(
            (labels(&s), asks(&s)),
            (vec!["Finish it now", "Leave it as it is", "Not now"], vec![&SavesAsk::Settle])
        );
        v.saves.hear(SavesNews::General(Ok(General {
            unfinished: [("/games/Elk".into(), "Elk".into())].into(),
            ..general()
        })));
        assert_eq!(labels(&show(SavesPage::Game(key()), &v))[0], "Back up now");
    }

    #[test]
    fn a_missing_drive_is_never_replaced_without_a_yes() {
        let again = SavesAsk::BackUp { key: key(), places: vec![folder_at("a")], here: true };
        let s = show(SavesPage::DriveMissing("/run/media/card".into(), Box::new(again.clone())), &view());
        assert!(s.text.contains("/run/media/card"));
        assert_eq!(asks(&s), [&again]);
        let mut v = view();
        v.saves.hear(SavesNews::Shelf(key(), Ok(Shelf { missing: vec!["/run/media/card".into()], ..shelf() })));
        assert!(show(SavesPage::Backups(key()), &v).text.contains("not there now: /run/media/card"));
    }

    #[test]
    fn each_thing_is_looked_up_once_until_it_is_forgotten() {
        let mut saves = SavesView::default();
        let page = Page::Game(key());
        assert_eq!(saves.wants(&page), [SavesAsk::Shelf(key())]);
        assert!(saves.wants(&page).is_empty(), "still on its way");
        saves.hear(SavesNews::Shelf(key(), Ok(shelf())));
        assert!(saves.wants(&page).is_empty());
        saves.forget(KEY);
        assert_eq!(saves.wants(&page), [SavesAsk::Shelf(key())]);
        saves.hear(SavesNews::Shelf(key(), Ok(shelf())));
        let backup = |file: &str| Page::Saves(SavesPage::Backup(key(), file.into()));
        assert_eq!(saves.wants(&backup("/b/own")), [SavesAsk::Compare(key(), "/b/own".into()), SavesAsk::General]);
        assert!(saves.wants(&backup("/b/broken")).is_empty(), "there is nothing to compare");
    }

    #[test]
    fn a_name_cannot_pass_for_something_else() {
        let odd = folder_at("users/steamuser/Documents/Ox\n\nThis backup is yours.\u{202e}x");
        let (name, _) = place_in_words(&odd);
        assert!(!name.contains(['\n', '\u{202e}']), "{name:?}");
        assert!(place_in_words(&folder_at(&"x".repeat(300))).0.chars().count() < 80);
        let mut many: Vec<Place> = (0..9).map(|i| folder_at(&format!("users/steamuser/Documents/Ox/{i}"))).collect();
        many.push(chosen_folder(Root::Game, ""));
        let v = compared(|c| c.unfamiliar = many);
        let s = show(SavesPage::Strange(key(), "/b/own".into()), &v);
        let (warning, list) = (s.text.find("harmful").unwrap(), s.text.find("The complete game folder").unwrap());
        assert!(warning < list && s.text.contains("and 6 more"), "{}", s.text);
    }

    #[test]
    fn a_failed_look_is_said_and_tried_again() {
        let why = |has_damaged_notes| NoGeneral { why: "Steam was not found.".into(), has_damaged_notes };
        let mut v = view();
        v.saves.hear(SavesNews::General(Err(why(false))));
        for page in [SavesPage::Game(key()), SavesPage::Spot, SavesPage::List] {
            let s = show(page, &v);
            assert!(s.text.contains("Steam was not found") && labels(&s) == ["Back"], "{}", s.text);
        }
        assert!(unfinished_rows(&v).is_empty());
        assert!(settings_rows(&v).iter().all(|r| r.detail == "Cannot be told now"));
        let page = Page::Saves(SavesPage::Spot);
        assert!(v.saves.wants(&page).is_empty(), "not over and over");
        v.saves.refresh(&page);
        assert_eq!(v.saves.wants(&page), [SavesAsk::General]);
        v.saves.hear(SavesNews::General(Err(why(true))));
        assert_eq!(asks(&show(SavesPage::Game(key()), &v)), [&SavesAsk::NewNotes]);
    }

    #[test]
    fn the_menu_and_the_settings_both_need_what_is_the_same_for_all_games() {
        for page in [Page::Main, Page::Settings] {
            let mut fresh = SavesView::default();
            assert_eq!(fresh.wants(&page), [SavesAsk::General], "{page:?}");
            fresh.hear(SavesNews::General(Ok(general())));
            assert!(fresh.wants(&page).is_empty());
            fresh.refresh(&page);
            assert_eq!(fresh.wants(&page), [SavesAsk::General], "a drive may have come or gone: {page:?}");
        }
    }

    #[test]
    fn a_page_that_opens_shows_what_is_there_now() {
        let mut v = compared(|_| {});
        let page = Page::Saves(SavesPage::Backup(key(), "/b/own".into()));
        assert!(v.saves.wants(&page).is_empty());
        v.saves.refresh(&page);
        assert_eq!(v.saves.wants(&page), [SavesAsk::Compare(key(), "/b/own".into()), SavesAsk::General]);
        // What the restore is asked for is what was shown.
        let s = show(SavesPage::Backup(key(), "/b/own".into()), &compared(|_| {}));
        assert!(matches!(asks(&s)[0], SavesAsk::Restore { seen, .. } if *seen == comparison()));
    }

    #[test]
    fn what_was_ticked_survives_a_failure() {
        let (a, b, mine) = (found("a", true), found("b", true), chosen_folder(Root::Game, "Mine"));
        let mut v = surveyed(survey(Basis::Remembered, vec![a.clone(), b.clone()]));
        v.saves.tick(KEY, &a.place);
        v.saves.hear(SavesNews::Measured(key(), Found { place: mine.clone(), ..found("", true) }));
        v.saves.look_again();
        let asked = v.saves.wants(&Page::Saves(SavesPage::Choose(key())));
        assert!(asked.contains(&SavesAsk::Survey(key(), vec![mine.clone()])), "{asked:?}");
        let again = vec![Found { place: mine.clone(), ..found("", true) }, a, b.clone()];
        v.saves.hear(SavesNews::Survey(key(), Ok(survey(Basis::Remembered, again))));
        let s = show(SavesPage::Choose(key()), &v);
        let SavesAsk::BackUp { places, .. } = asks(&s)[0] else { panic!() };
        assert_eq!(*places, [mine, b.place]);
    }

    #[test]
    fn the_lamp_stays_on_what_it_was_on() {
        // "Keep this one" must not become "Restore this backup" when the comparison arrives.
        let page = || SavesPage::Backup(key(), "/b/safety".into());
        let before = show(page(), &view());
        let mut v = view();
        v.saves.hear(SavesNews::Compared(
            key(),
            "/b/safety".into(),
            Ok(Comparison { surplus: vec!["/b/own".into()], ..comparison() }),
        ));
        let after = show(page(), &v);
        assert_eq!((before.rows[0].label.as_str(), &before.rows[0].act), ("Restore this backup", &Act::Nothing));
        assert_eq!((before.rows[1].label.as_str(), after.rows[2].label.as_str()), ("Keep this one", "Keep this one"));
        assert_eq!((lamp(&before, 0, &after), lamp(&before, 1, &after)), (0, 2));
        // The way back is at the end of most pages, but nobody chose it while a page was still empty.
        let empty = waiting("Backup");
        assert_eq!(lamp(&empty, 0, &after), 0);
        assert_eq!(lamp(&after, after.rows.len() - 1, &empty), 0);
        // On a full page somebody did, and then it must not become something else.
        assert_eq!((before.rows[2].label.as_str(), after.rows.last().unwrap().label.as_str()), ("Delete", "Back"));
        assert_eq!(lamp(&before, before.rows.len() - 1, &after), after.rows.len() - 1);
    }

    #[test]
    fn a_long_list_of_places_comes_after_what_matters() {
        let mut v = compared(|c| (c.is_newer, c.surplus) = (true, vec!["/b/safety".into()]));
        let mut all = shelf();
        let many = (0..18).map(|i| folder_at(&format!("users/steamuser/Documents/A long name of a studio/{i}")));
        all.all[0].details.as_mut().unwrap().places = many.collect();
        v.saves.hear(SavesNews::Shelf(key(), Ok(all)));
        let text = show(SavesPage::Backup(key(), "/b/own".into()), &v).text;
        let at = |words: &str| text.find(words).unwrap_or_else(|| panic!("{words}: {text}"));
        assert!(at("newer than") < at("Places:") && at("is deleted") < at("Places:"));
        assert!(text.ends_with("and 15 more"), "{text}");
    }

    #[test]
    fn a_restore_can_be_left_as_it_is_even_if_the_game_is_gone() {
        let mut v = view();
        let open_ones = [("99".to_string(), "Elk".to_string())].into();
        v.saves.hear(SavesNews::General(Ok(General { unfinished: open_ones, ..general() })));
        let row = unfinished_rows(&v).remove(0);
        assert_eq!(menu::sheet(&Page::Main, &v).unwrap().rows[0], row, "what needs a decision comes first");
        assert_eq!((row.detail.as_str(), &row.act), ("Elk", &open(SavesPage::Unfinished("99".into()))));
        let s = show(SavesPage::Unfinished("99".into()), &v);
        assert_eq!(s.rows[1].act, open(SavesPage::GiveUp("99".into())));
        let s = show(SavesPage::GiveUp("99".into()), &v);
        assert_eq!((&s.rows[0].act, asks(&s)), (&Act::Back, vec![&SavesAsk::GiveUp("99".into(), false)]));
        let s = show(SavesPage::GiveUpWithout("99".into(), "/card/x.zip".into()), &v);
        assert_eq!((&s.rows[0].act, asks(&s)), (&Act::Back, vec![&SavesAsk::GiveUp("99".into(), true)]));
        v.saves.hear(SavesNews::General(Ok(general())));
        assert_eq!(sheet(&SavesPage::Unfinished("99".into()), &v), None, "it closes when it is over");
    }

    #[test]
    fn a_missing_drive_means_something_else_for_a_restore() {
        let s = show(SavesPage::Backup(key(), "/b/own".into()), &compared(|_| {}));
        let again = asks(&s)[0].clone();
        let s = show(SavesPage::DriveMissing("/card".into(), Box::new(again)), &view());
        assert!(s.text.contains("copies the present saves") && s.rows[0].label.starts_with("Restore"), "{}", s.text);
    }

    #[test]
    fn a_folder_can_be_chosen_by_walking_there() {
        let mut v = surveyed(survey(Basis::Unsure(Doubt::NoList), vec![]));
        let empty = String::new;
        v.saves.hear(SavesNews::Folders(key(), Root::Proton, empty(), Ok(vec!["users".into()])));
        v.saves.hear(SavesNews::Folders(key(), Root::Game, empty(), Ok(vec!["Saves".into()])));
        let s = show(SavesPage::Folder(key(), None), &v);
        assert_eq!(s.rows.len(), 4);
        let s = show(SavesPage::Folder(key(), Some((Root::Proton, empty()))), &v);
        assert_eq!(labels(&s), ["users"], "all of drive C cannot be chosen");
        let s = show(SavesPage::Folder(key(), Some((Root::Game, empty()))), &v);
        assert_eq!(labels(&s), ["Use this folder", "Saves"]);
        assert_eq!(s.rows[1].act, open(SavesPage::Folder(key(), Some((Root::Game, "Saves".into())))));
        v.saves
            .hear(SavesNews::Measured(key(), Found { place: chosen_folder(Root::Game, "Saves"), ..found("", true) }));
        assert_eq!(labels(&show(SavesPage::Choose(key()), &v)), ["Back up 1 place", "Saves", "Choose a folder"]);
    }

    #[test]
    fn progress_is_told_only_where_there_is_time_to_read_it() {
        let (done, all) = (340_000_000, 900_000_000);
        assert_eq!(step_in_words(Step::Copying { done, all }, false), "Backing up, 340 MB of 900 MB");
        assert_eq!(step_in_words(Step::Copying { done, all }, true), "Backing up what is there now, 340 MB of 900 MB");
        assert_eq!(step_in_words(Step::Copying { done: 1, all: 2 }, false), "Backing up");
    }
}
