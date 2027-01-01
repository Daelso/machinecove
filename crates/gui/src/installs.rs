//! The pages for installing GOG games: what each one lists, and what it needs to know first. No drawing and no files
//! here.

mod dlc;

pub use dlc::Together;
use dlc::{Choice, in_language, short_name};

use crate::menu::{Act, Mark, Page, Row, Sheet};
use crate::saves::{back, count, first_few, page, readable, readable_text, so_far, start};
use crate::session::{Ending, Entry, State, View, Wait, name};
use machinecove_core::gog::{Language, Wants};
use machinecove_core::names::shown;
use machinecove_engine::installs::read::{Refusal, Setup, Stamp};
use machinecove_engine::installs::{Case, Decision, Done, Fit, Order, Outlook, Step, Unsettled};
use machinecove_engine::offer::Offer;
use machinecove_engine::size::size_in_words;
use std::path::{Path, PathBuf};

/// Installers are named by the key of their entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallsPage {
    /// What can be done with an installer, and all that is chosen before installing.
    Offer(String),
    /// Which games folder it goes into.
    Folder(String),
    Language(String),
    /// Which DLC go in with the game.
    Dlc(String),
    /// The game is installed. Opened as the only page, so that its way back leads to the list.
    Done(Finished),
    /// An install that the user has to decide about, by its ID. What the page says follows from its [`Case`].
    Unsettled(String),
    /// Whether to close the window although the game with this title is still being installed.
    Close(String),
}

/// An install that came to its end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finished {
    done: Done,
    /// How much space the files of the installer take that are still there, and how much the deleted ones took.
    left: u64,
    freed: u64,
    /// The names of the DLC that went in with it.
    dlc: Vec<String>,
}

/// What the worker is asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallsAsk {
    /// Which of the DLC can go in.
    Fits(Box<Together>),
    /// Where this would go, and whether there is room for it.
    Outlook(Order),
    /// The installs that did not come to their end.
    Unsettled,
    Install(Order),
    /// Look through the folders for a game that was just installed, and then show the end page.
    End(Finished),
    Decide(String, Decision),
}

impl InstallsAsk {
    /// What the window says while the worker is at it. `None` for what is only looked up.
    pub fn busy(&self) -> Option<Wait> {
        match self {
            Self::Fits(_) | Self::Outlook(_) | Self::Unsettled => None,
            Self::Install(order) => Some(Wait {
                title: heading(order),
                text: step_in_words(Step::Checking),
                // The worker hears of it with its first step.
                can_stop: true,
            }),
            Self::End(_) => Some("Looking through your folders".into()),
            Self::Decide(..) => Some("One moment".into()),
        }
    }
}

/// What a row of these pages does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Do {
    Ask(InstallsAsk),
    /// Keep this choice for the installer that consists of these files.
    Pick(Vec<Stamp>, Pick),
    /// Cancel the install, and close the window once that is cleared up.
    Close,
}

/// What the user chose for one install.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pick {
    Folder(PathBuf),
    Language(String),
    /// Whether these installers are deleted afterwards, each by its files.
    Delete(bool, Vec<Vec<Stamp>>),
    /// Whether the DLC goes in whose installer consists of these files.
    Dlc(Vec<Stamp>, bool),
}

/// What the worker found out.
#[derive(Debug, Clone)]
pub enum InstallsNews {
    /// One for each of the DLC.
    Fits(Box<Together>, Vec<Fit>),
    Outlook(Order, Result<Outlook, String>),
    Unsettled(Vec<Unsettled>),
    /// The install came to its end. The list of games does not show it yet.
    Installed(Finished),
    /// Now it does, if the game is where MachineCove looks.
    End(Finished),
    /// An install or a decision is over, and this is what the user should know.
    Over {
        title: String,
        text: String,
        worked: bool,
        ending: Ending,
    },
}

impl InstallsNews {
    pub fn failed(why: &str) -> Self {
        Self::Over { title: "That did not work".into(), text: whole(why), worked: false, ending: Ending::Badly }
    }

    /// The error says what became of the game.
    pub fn cancelled(why: &str) -> Self {
        let text = whole(why.strip_prefix("Cancelled. ").unwrap_or(why));
        Self::Over { title: "Cancelled".into(), text, worked: false, ending: Ending::Quietly }
    }

    pub fn decided(decision: Decision) -> Self {
        let (title, text) = match decision {
            Decision::KeepFolder => ("Kept", "MachineCove treats this folder like any other game from now on."),
            Decision::RemoveCopy => ("Removed", "The unfinished copy is gone."),
            Decision::DeleteInstaller => ("Deleted", "The rest of the installer is gone. The game stays installed."),
            Decision::KeepInstaller => ("Kept", "The rest of the installer stays, and MachineCove does not ask again."),
        };
        let ending = match decision {
            Decision::RemoveCopy | Decision::DeleteInstaller => Ending::Well,
            Decision::KeepFolder | Decision::KeepInstaller => Ending::Quietly,
        };
        Self::Over { title: title.into(), text: text.into(), worked: true, ending }
    }
}

/// What these pages know so far.
#[derive(Debug, Clone, Default)]
pub struct InstallsView {
    picks: Picks,
    fits: Vec<(Together, Asked<Vec<Fit>>)>,
    outlooks: Vec<(Order, Asked<Result<Outlook, String>>)>,
    unsettled: Asked<Vec<Unsettled>>,
}

/// What the user chose for the installer that consists of these files. Nothing of it holds for another one.
#[derive(Debug, Clone, Default)]
struct Picks {
    installer: Vec<Stamp>,
    folder: Option<PathBuf>,
    language: Option<String>,
    /// Whether to delete the installers, and which ones the user was asked about.
    delete: Option<(bool, Vec<Vec<Stamp>>)>,
    /// The DLC that the user ticked or unticked, each by the files of its installer.
    dlc: Vec<(Vec<Stamp>, bool)>,
}

impl Picks {
    /// `None` if the user has not touched this very installer.
    fn dlc(&self, addon: &Setup) -> Option<bool> {
        self.dlc.iter().find(|(files, _)| *files == addon.stamp).map(|(_, on)| *on)
    }
}

/// Something to ask the worker for. An old answer is shown until the new one is there.
#[derive(Debug, Clone)]
struct Asked<T> {
    answer: Option<T>,
    is_old: bool,
    is_pending: bool,
}

impl<T> Default for Asked<T> {
    fn default() -> Self {
        Self { answer: None, is_old: false, is_pending: false }
    }
}

impl<T> Asked<T> {
    /// Whether to ask now. Then it counts as asked.
    fn must_ask(&mut self) -> bool {
        let must = !self.is_pending && (self.answer.is_none() || self.is_old);
        if must {
            (self.is_old, self.is_pending) = (false, true);
        }
        must
    }

    fn hear(&mut self, answer: T) {
        (self.answer, self.is_pending) = (Some(answer), false);
    }
}

impl InstallsView {
    /// Keeps what the worker found out.
    pub fn hear(&mut self, news: InstallsNews) {
        match news {
            InstallsNews::Outlook(order, outlook) => {
                if let Some((_, asked)) = self.outlooks.iter_mut().find(|(known, _)| *known == order) {
                    asked.hear(outlook);
                }
            }
            InstallsNews::Fits(together, fits) => {
                if let Some((_, asked)) = self.fits.iter_mut().find(|(known, _)| *known == *together) {
                    asked.hear(fits);
                }
            }
            InstallsNews::Unsettled(all) => self.unsettled.hear(all),
            // These are the window's business.
            InstallsNews::Installed(_) | InstallsNews::End(_) | InstallsNews::Over { .. } => {}
        }
    }

    /// Free space and names may have changed. What the user chose stays.
    pub fn look_again(&mut self) {
        self.outlooks.iter_mut().for_each(|(_, asked)| asked.is_old = true);
        self.unsettled.is_old = true;
    }

    /// Before a page opens: what it shows may have changed since it was looked up.
    pub fn refresh(&mut self, page: &Page) {
        if let Page::Installs(InstallsPage::Offer(key)) = page {
            let is_about = |setup: &Setup| setup.exe == Path::new(key);
            self.outlooks.retain(|(order, _)| order.setups.first().is_some_and(is_about));
            self.fits.retain(|(together, _)| is_about(&together.game));
        }
        if matches!(page, Page::Main | Page::Installs(_)) {
            self.look_again();
        }
    }

    /// Keeps a choice of the user, and forgets those for any other installer.
    pub fn pick(&mut self, installer: &[Stamp], pick: Pick) {
        if self.picks.installer != installer {
            self.picks = Picks { installer: installer.into(), ..Picks::default() };
        }
        match pick {
            Pick::Folder(folder) => self.picks.folder = Some(folder),
            Pick::Language(code) => self.picks.language = Some(code),
            Pick::Delete(on, installers) => self.picks.delete = Some((on, installers)),
            Pick::Dlc(files, on) => {
                self.picks.dlc.retain(|(known, _)| *known != files);
                self.picks.dlc.push((files, on));
            }
        }
    }

    /// `None` if nothing was chosen for this very installer.
    fn picked(&self, setup: &Setup) -> Option<&Picks> {
        Some(&self.picks).filter(|picks| picks.installer == setup.stamp)
    }

    /// `None` until the worker has looked at them.
    fn fits(&self, game: &Setup, addons: &[Setup], wants: &Wants) -> Option<&[Fit]> {
        let is_it = |t: &Together| t.game == *game && t.wants == *wants && t.addons == addons;
        self.fits.iter().find(|(known, _)| is_it(known))?.1.answer.as_deref()
    }

    fn outlook(&self, order: &Order) -> Option<&Result<Outlook, String>> {
        self.outlooks.iter().find(|(known, _)| known == order)?.1.answer.as_ref()
    }
}

impl Finished {
    pub fn new(done: Done, order: &Order) -> Self {
        let files = files(order.setups.iter());
        let stays = |file: &Stamp| !order.delete_installers || done.kept.iter().any(|(path, _)| *path == file.path);
        let size = |stay: bool| {
            files.iter().filter(|file| stays(file) == stay).map(|file| file.size).fold(0, u64::saturating_add)
        };
        let (left, freed) = (size(true), size(false));
        let dlc = order
            .setups
            .split_first()
            .map(|(game, addons)| addons.iter().map(|addon| short_name(game, &addon.title)).collect());
        Self { done, left, freed, dlc: dlc.unwrap_or_default() }
    }

    /// The new folder of the game.
    pub fn place(&self) -> &Path {
        &self.done.place
    }
}

/// The files of these installers, each once. Two of them may share some.
fn files<'a>(setups: impl Iterator<Item = &'a Setup>) -> Vec<&'a Stamp> {
    let mut files: Vec<&Stamp> = setups.flat_map(|setup| &setup.stamp).collect();
    files.sort_by_key(|file| &file.path);
    files.dedup_by_key(|file| &file.path);
    files
}

/// What the open page needs and nobody asked for yet.
pub fn wants(page: &Page, view: &mut View) -> Vec<InstallsAsk> {
    let choice = match page {
        Page::Installs(InstallsPage::Offer(key) | InstallsPage::Folder(key) | InstallsPage::Dlc(key)) => {
            Choice::of(key, view)
        }
        _ => None,
    };
    // How much space it takes is only known once it is known what goes in.
    let together = choice.as_ref().filter(|choice| !choice.is_known).map(Choice::together);
    let choice = choice.filter(|choice| choice.is_known);
    let orders: Vec<Order> = choice
        .map(|choice| view.settings.folders.iter().map(|folder| look_at(&choice, folder)).collect())
        .unwrap_or_default();
    let mut all = Vec::new();
    let known = &mut view.installers;
    if let Some(together) = together {
        if !known.fits.iter().any(|(other, _)| *other == together) {
            known.fits.push((together.clone(), Asked::default()));
        }
        let asked = known.fits.iter_mut().find(|(other, _)| *other == together);
        if asked.is_some_and(|(_, asked)| asked.must_ask()) {
            all.push(InstallsAsk::Fits(Box::new(together)));
        }
    }
    for order in orders {
        if !known.outlooks.iter().any(|(other, _)| *other == order) {
            known.outlooks.push((order.clone(), Asked::default()));
        }
        let asked = known.outlooks.iter_mut().find(|(other, _)| *other == order);
        if asked.is_some_and(|(_, asked)| asked.must_ask()) {
            all.push(InstallsAsk::Outlook(order));
        }
    }
    if matches!(page, Page::Main | Page::Installs(InstallsPage::Unsettled(_))) && known.unsettled.must_ask() {
        all.push(InstallsAsk::Unsettled);
    }
    all
}

fn open(page: InstallsPage) -> Act {
    Act::Open(Page::Installs(page))
}

fn ask(ask: InstallsAsk) -> Act {
    Act::Installs(Do::Ask(ask))
}

fn pick(setup: &Setup, pick: Pick) -> Act {
    Act::Installs(Do::Pick(setup.stamp.clone(), pick))
}

/// Whether this is the switch for deleting the installer.
pub fn deletes_installers(row: &Row) -> bool {
    matches!(row.act, Act::Installs(Do::Pick(_, Pick::Delete(..))))
}

/// The page that a tile opens.
pub fn page_of(entry: &Entry) -> Page {
    let key = entry.key.clone();
    match &entry.install {
        _ if entry.state == State::Installer => Page::Installs(InstallsPage::Offer(key)),
        // Until the user has decided, nothing else can be done with it.
        Some(one) if entry.state == State::NotReady => Page::Installs(InstallsPage::Unsettled(one.id.clone())),
        _ => Page::Game(key),
    }
}

/// The row on the page of a game, if the user has something to decide about how it was installed.
pub fn row(entry: &Entry) -> Option<Row> {
    let one = entry.install.as_ref()?;
    let (label, detail) = in_short(&one.what)?;
    Some(Row::new(label, detail, open(InstallsPage::Unsettled(one.id.clone()))))
}

/// The rows in the main menu: what the user has to decide and no game in the list shows.
pub fn menu_rows(view: &View) -> Vec<Row> {
    let is_shown = |id: &str| view.entries.iter().filter_map(|e| e.install.as_ref()).any(|one| one.id == id);
    let all = view.installers.unsettled.answer.iter().flatten().filter(|one| !is_shown(&one.id));
    all.filter_map(|one| {
        let (label, _) = in_short(&one.what)?;
        Some(Row::new(label, title_of(one), open(InstallsPage::Unsettled(one.id.clone()))))
    })
    .collect()
}

/// `None` if there is nothing to decide.
fn in_short(case: &Case) -> Option<(&'static str, String)> {
    Some(match case {
        Case::Interrupted { .. } => ("Installing was interrupted", "You decide what happens to it".into()),
        Case::Leftover(copy) => ("An unfinished copy is left", format!("Up to {}", size_in_words(copy.bytes))),
        Case::InstallerLeft(rest) => ("A part of the installer is left", size_in_words(rest.bytes)),
        _ => return None,
    })
}

fn title_of(one: &Unsettled) -> String {
    if one.title.is_empty() { "a game".into() } else { readable(&one.title) }
}

/// The heading while this is installed.
pub fn heading(order: &Order) -> String {
    format!("Installing {}", title(order))
}

pub fn title(order: &Order) -> String {
    order.setups.first().map(|game| readable(&game.title)).unwrap_or_default()
}

/// What is about to happen, for the user who waits.
pub fn step_in_words(step: Step) -> String {
    match step {
        Step::Checking => "Looking at the installer".into(),
        Step::Unpacking { done, all, file, files } => {
            format!("{}\nFile {} of {files}", so_far("Unpacking", done, all), file.max(1))
        }
        Step::Writing => "Writing to the drive".into(),
        Step::Reading { done, all } => so_far("Reading it back", done, all),
        Step::Placing => "Putting the game in its place".into(),
        Step::CleaningUp => "Clearing up".into(),
    }
}

/// What came of an install that was interrupted, once MachineCove has looked after it. `None` if there is nothing to
/// say: the user finds what is left to decide on a page of its own.
pub fn settled_in_words(one: &Unsettled) -> Option<String> {
    let title = title_of(one);
    Some(match &one.what {
        Case::Unfinished => {
            format!("Installing {title} was interrupted, so it is not installed. The unfinished copy is removed.")
        }
        Case::Complete => format!("Installing {title} was interrupted at the very end. The game is complete."),
        Case::Trouble(why) => format!("The unfinished install of {title} is not cleared up yet. {}", whole(why)),
        _ => return None,
    })
}

/// A message of the engine, which may have names from an installer in it.
pub fn whole(why: &str) -> String {
    sentence(&shown(why))
}

fn sentence(text: &str) -> String {
    if text.ends_with(['.', '?', '!', '…']) { text.into() } else { format!("{text}.") }
}

/// The whole path, because it says where something is.
fn at(path: &Path) -> String {
    shown(&path.display().to_string())
}

fn names<'a>(files: impl IntoIterator<Item = &'a PathBuf>) -> String {
    first_few(files.into_iter().map(|file| readable(&name(file))).collect(), 3)
}

/// What a page looks like right now. `None` if the thing it is about is gone.
pub fn sheet(at: &InstallsPage, view: &View) -> Option<Sheet> {
    Some(match at {
        InstallsPage::Offer(key) => {
            let (entry, offer) = offered(key, view)?;
            let title = readable(&entry.title);
            match offer {
                Offer::Ready { .. } => before_installing(title, &Choice::of(key, view)?, view),
                Offer::No(refusal) => refused(title, refusal),
                Offer::Update { setup, installed, version, .. } => {
                    another_version(title, setup, installed, version.as_deref(), view)
                }
                Offer::AddonAlone { .. } => page(title, sentence(&offer.to_string()), vec![back("Back")]),
                Offer::AddonEarly { .. } => {
                    page(title, sentence(&offer.to_string()), vec![Row::new("Look again", "", Act::Scan), back("Back")])
                }
            }
        }
        InstallsPage::Folder(key) => folders(&Choice::of(key, view)?, view),
        InstallsPage::Language(key) => languages(&Choice::of(key, view).filter(|choice| choice.asks_language)?, view),
        InstallsPage::Dlc(key) => dlc::sheet(&Choice::of(key, view)?, view)?,
        InstallsPage::Done(finished) => done(finished, view),
        InstallsPage::Unsettled(id) => {
            let looked_up = view.installers.unsettled.answer.iter().flatten();
            let mut all = view.entries.iter().filter_map(|e| e.install.as_ref()).chain(looked_up);
            decide(all.find(|one| one.id == *id)?)?
        }
        InstallsPage::Close(title) => page(
            "Stop installing?",
            format!(
                "{title} is still being installed. If you close MachineCove now, this is cancelled, and what was \
                 unpacked so far is removed."
            ),
            vec![
                Row::new("Keep installing", "", Act::Back),
                Row::new("Cancel and close", "", Act::Installs(Do::Close)),
            ],
        ),
    })
}

fn offered<'a>(key: &str, view: &'a View) -> Option<(&'a Entry, &'a Offer)> {
    let entry = view.entries.iter().find(|e| e.key == key)?;
    Some((entry, entry.offer.as_deref()?))
}

// ---- before installing

/// The games folder it goes into. `None` if the user has to say.
fn folder<'a>(setup: &Setup, view: &'a View) -> Option<&'a Path> {
    let all = || view.settings.folders.iter().map(PathBuf::as_path);
    match view.installers.picked(setup).and_then(|picks| picks.folder.as_deref()) {
        Some(picked) => all().find(|folder| *folder == picked),
        // The one that the installer is in. If they lie in each other, that is the nearest one.
        None => all().filter(|folder| setup.exe.starts_with(folder)).max_by_key(|folder| folder.components().count()),
    }
}

/// Steam's own language, if the installer does not have it.
fn lacking(choice: &Choice, view: &View) -> Option<&'static str> {
    let steam = view.language.as_deref().filter(|name| in_language(&choice.languages, name).is_none())?;
    Some(Language::of_steam(steam)?.name)
}

fn language_name(code: &str) -> &str {
    Language::coded(code).map_or(code, |language| language.name)
}

fn order(choice: &Choice, folder: &Path, delete_installers: bool) -> Order {
    let setups = choice.setups().cloned().collect();
    Order { setups, root: folder.into(), wants: choice.wants.clone(), delete_installers }
}

/// The same for looking only.
fn look_at(choice: &Choice, folder: &Path) -> Order {
    order(choice, folder, false)
}

enum Room<'a> {
    /// The worker has not looked yet.
    Unknown,
    Enough(&'a Outlook),
    TooFull(&'a Outlook),
    /// The folder cannot be used, for this reason.
    None(&'a str),
}

fn room<'a>(choice: &Choice, folder: &Path, view: &'a View) -> Room<'a> {
    match view.installers.outlook(&look_at(choice, folder)).filter(|_| choice.is_known) {
        None => Room::Unknown,
        Some(Ok(outlook)) if outlook.must_fit().is_ok() => Room::Enough(outlook),
        Some(Ok(outlook)) => Room::TooFull(outlook),
        Some(Err(why)) => Room::None(why),
    }
}

fn program(setup: &Setup) -> Option<&str> {
    Some(setup.notes.as_ref()?.main.as_ref()?.path.as_str())
}

/// Why an installer may still be needed after installing.
fn still_needed(choice: &Choice) -> Option<&'static str> {
    if choice.setups().any(|setup| !setup.concerns.is_empty()) {
        Some("the game may not start")
    } else if program(choice.game).is_none() {
        Some("its program is not known")
    } else {
        None
    }
}

fn deletes(choice: &Choice, view: &View) -> bool {
    let usual = view.settings.delete_installers && still_needed(choice).is_none();
    let Some(picks) = view.installers.picked(choice.game) else { return usual };
    let Some((on, asked)) = &picks.delete else { return usual };
    if !on {
        // Whatever else turns up, what the user wants to keep is kept.
        return false;
    }
    // A DLC that was ticked by itself since then was not meant. One that the user ticked was.
    let is_meant = |setup: &Setup| asked.contains(&setup.stamp) || picks.dlc(setup) == Some(true);
    choice.setups().all(is_meant) || usual
}

fn before_installing(title: String, choice: &Choice, view: &View) -> Sheet {
    let setup = choice.game;
    let folder = folder(setup, view);
    let room = folder.map(|folder| (folder, room(choice, folder, view)));
    let others_have_room =
        || view.settings.folders.iter().any(|f| matches!(self::room(choice, f, view), Room::Enough(_)));
    let elsewhere = || {
        if others_have_room() { "Another games folder has room." } else { "The menu can add another games folder." }
    };
    let mut lines = Vec::new();
    if !setup.version.is_empty() {
        lines.push(format!("Version {}", start(&setup.version, 30)));
    }
    lines.push(match &room {
        None => "Choose the games folder that it goes into.".into(),
        Some((folder, Room::Unknown)) => format!("Looking at {}", at(folder)),
        Some((_, Room::Enough(outlook))) => format!(
            "It takes {} in a new folder: {}\n{} are free there.",
            size_in_words(outlook.bytes),
            at(&outlook.place),
            size_in_words(outlook.free)
        ),
        Some((folder, Room::TooFull(outlook))) => format!(
            "There is not enough space in {}. The game takes {}. With something to spare, this needs {}, and {} are \
             free. {}",
            at(folder),
            size_in_words(outlook.bytes),
            size_in_words(outlook.needed),
            size_in_words(outlook.free),
            elsewhere()
        ),
        Some((folder, Room::None(why))) => {
            format!("It cannot go into {}: {} {}", at(folder), sentence(&reason(folder, why)), elsewhere())
        }
    });
    let concerns = choice.concerns();
    if !concerns.is_empty() {
        // Before anything that can wait: a page that is too long loses its end.
        lines.push("\nThis game may not start:".into());
        lines.extend(concerns.iter().take(3).map(|concern| start(concern, 70)));
        if let more @ 1.. = concerns.len().saturating_sub(3) {
            lines.push(format!("and {more} more"));
        }
        lines.push(String::new());
    }
    if !choice.coming.is_empty() {
        let it = if choice.coming.len() == 1 { "this" } else { "one of them" };
        if concerns.is_empty() {
            lines.push(String::new());
        }
        lines.push(format!("Not ready yet: {}", first_few(choice.coming.clone(), 2)));
        lines.push(format!("If {it} is DLC for the game, wait for it. DLC cannot be added later yet.\n"));
    }
    lines.push(match program(setup) {
        Some(path) => format!("Program: {}", readable(path)),
        None => "Its program is not known yet. MachineCove looks for it while installing.".into(),
    });
    let brings = choice.brings();
    if !brings.is_empty() {
        lines.push(format!("Uses {}, which Proton brings.", brings.join(" and ")));
    }

    let key = || setup.exe.to_string_lossy().into_owned();
    let folder_detail = match &room {
        None => "Choose one".into(),
        Some((folder, Room::TooFull(_))) => format!("Too full: {}", at(folder)),
        Some((folder, Room::None(_))) => format!("Cannot be used: {}", at(folder)),
        Some((folder, _)) => at(folder),
    };
    let mut rows = vec![Row::new("Folder", folder_detail, open(InstallsPage::Folder(key())))];
    if choice.asks_language {
        let is_picked = view.installers.picked(setup).is_some_and(|picks| picks.language.is_some());
        let note = lacking(choice, view).filter(|_| !is_picked).map(|name| format!(". {name} is not in it"));
        let detail = format!("{}{}", language_name(&choice.wants.language), note.unwrap_or_default());
        rows.push(Row::new("Language", detail, open(InstallsPage::Language(key()))));
    }
    rows.extend(choice.row());
    let bytes = files(choice.setups()).iter().map(|file| file.size).fold(0, u64::saturating_add);
    let (on, size) = (deletes(choice, view), size_in_words(bytes));
    let detail = match still_needed(choice) {
        _ if on => format!("Frees {size}"),
        Some(why) => format!("Off: {why}. Frees {size}"),
        None => format!("Off. Frees {size}"),
    };
    let act = pick(setup, Pick::Delete(!on, choice.setups().map(|setup| setup.stamp.clone()).collect()));
    rows.push(Row::switch("Delete the installer afterwards", detail, on, act));
    // Always there and always the last one, so that nothing moves when the worker answers, and nobody presses A on
    // something else.
    let (detail, act) = match room {
        Some((folder, Room::Enough(_))) => {
            let detail = if on { "The installer is deleted once the game is complete" } else { "The installer stays" };
            (detail, ask(InstallsAsk::Install(order(choice, folder, on))))
        }
        Some((_, Room::Unknown)) => ("Looking at the folder", Act::Nothing),
        Some((_, Room::TooFull(_))) => ("Not enough space", Act::Nothing),
        Some((_, Room::None(_))) => ("This folder cannot be used", Act::Nothing),
        None => ("Choose the folder first", Act::Nothing),
    };
    rows.push(Row::new("Install", detail, act));
    page(title, lines.join("\n").trim_end(), rows)
}

fn folders(choice: &Choice, view: &View) -> Sheet {
    let setup = choice.game;
    let now = folder(setup, view);
    let mut rows: Vec<Row> = view
        .settings
        .folders
        .iter()
        .map(|folder| {
            let act = || pick(setup, Pick::Folder(folder.clone()));
            let (detail, act) = match room(choice, folder, view) {
                Room::Unknown => (format!("Looking at {}", at(folder)), act()),
                Room::Enough(outlook) => (format!("{} free, {}", size_in_words(outlook.free), at(folder)), act()),
                Room::TooFull(outlook) => {
                    (format!("Too full: {} free, {}", size_in_words(outlook.free), at(folder)), Act::Nothing)
                }
                Room::None(why) => (format!("Cannot be used: {}", reason(folder, why)), Act::Nothing),
            };
            Row::pick(readable(&name(folder)), detail, now == Some(folder), act)
        })
        .collect();
    rows.sort_by_key(|row| row.mark != Mark::Pick(true));
    rows.push(back("Back"));
    let needed = view.settings.folders.iter().find_map(|folder| match room(choice, folder, view) {
        Room::Enough(outlook) | Room::TooFull(outlook) => Some(outlook.needed),
        _ => None,
    });
    let needed = needed.map(|bytes| format!("With something to spare, this needs {}. ", size_in_words(bytes)));
    let text = format!(
        "{} gets a new folder in the one you choose. {}The menu can add more games folders.",
        readable(&setup.title),
        needed.unwrap_or_default()
    );
    page("Which games folder?", text, rows)
}

/// Why this folder cannot be used, without its path, which is said already or would leave no room.
fn reason(folder: &Path, why: &str) -> String {
    let start = format!("{}: ", folder.display());
    readable_text(&shown(why.strip_prefix(&start).unwrap_or(why)))
}

fn languages(choice: &Choice, view: &View) -> Sheet {
    let rows = choice.languages.iter().copied().map(|code| {
        let act = pick(choice.game, Pick::Language(code.clone()));
        let without = choice.without(code);
        let detail = if without.is_empty() { String::new() } else { format!("Without {}", first_few(without, 2)) };
        Row::pick(language_name(code), detail, *code == choice.wants.language, act)
    });
    let mut rows: Vec<Row> = rows.collect();
    rows.sort_by_key(|row| row.mark != Mark::Pick(true));
    let mut text = format!("Some files of {} are only for one language.", readable(&choice.game.title));
    if let Some(name) = lacking(choice, view) {
        text += &format!(" Steam is in {name}, which this installer does not have.");
    }
    page("Which language?", text, rows)
}

/// What the page of something says that is still being copied.
pub fn still_copying() -> String {
    format!(
        "{}\n\nMachineCove looks again by itself. It can go on once nothing has changed for a minute.",
        sentence(&Refusal::Copying.to_string())
    )
}

fn refused(title: String, refusal: &Refusal) -> Sheet {
    let mut text = sentence(&refusal.to_string());
    let mut rows = vec![Row::new("Look again", "", Act::Scan), back("Back")];
    match refusal {
        Refusal::NotGog | Refusal::RarParts | Refusal::Unreadable(_) => {
            text += "\n\nInstall the game on a Windows PC and copy its folder to your games folder instead.";
            rows.remove(0);
        }
        Refusal::Copying => {
            text = still_copying();
        }
        Refusal::PartMissing(_) | Refusal::Damaged(_) => {}
    }
    page(title, text, rows)
}

fn another_version(title: String, setup: &Setup, installed: &Path, version: Option<&str>, view: &View) -> Sheet {
    let there = version.map_or("Another version".into(), |version| format!("Version {}", readable(version)));
    let new = if setup.version.is_empty() { String::new() } else { format!(", version {}", readable(&setup.version)) };
    let text = format!(
        "{there} of {title} is installed in {}.\n\nMachineCove cannot change the version of a game yet. By hand it goes \
         like this: back up its saves, delete that folder, and then install this one{new}. Saves inside the game's \
         folder go with it.",
        at(installed)
    );
    let mut rows = vec![back("Back")];
    if let Some(game) = view.entries.iter().find(|e| e.game.as_ref().is_some_and(|g| g.place == installed)) {
        rows.insert(0, Row::new("Go to the installed game", at(installed), Act::Open(page_of(game))));
    }
    page(title, text, rows)
}

// ---- afterwards

fn done(finished: &Finished, view: &View) -> Sheet {
    let Finished { done, left, freed, dlc } = finished;
    let game = view.entries.iter().find(|e| e.game.as_ref().is_some_and(|g| g.place == done.place));
    // The user may have chosen one meanwhile.
    let exe = done.exe.as_ref().or_else(|| game?.game.as_ref()?.exe.as_ref());
    let can_choose = game.and_then(|e| e.game.as_ref()).is_some_and(|g| !g.programs.is_empty());
    let mut rows = vec![Row::new("Later", "It waits in the list", Act::Back)];
    let program = match (exe, game) {
        (Some(exe), Some(game)) if game.state.can_tick() => {
            rows.insert(0, Row::new("Add to Steam now", "You see every change first", Act::Open(Page::Confirm)));
            format!("Program: {}", readable(&exe.strip_prefix(&done.place).unwrap_or(exe).display().to_string()))
        }
        // An older game was in the same folder.
        (Some(_), Some(game)) if game.state != State::NotReady => {
            rows = vec![back("OK")];
            "It is in Steam already.".into()
        }
        (Some(_), game) => {
            rows = vec![Row::new("Look again", "", Act::Scan), back("Later")];
            let why = match (game, &view.trouble) {
                (Some(game), _) => sentence(&readable(&game.about)),
                (None, Some(trouble)) => sentence(&readable_text(&shown(trouble))),
                (None, None) => "MachineCove does not find it in your games folders.".into(),
            };
            format!("It cannot be added to Steam yet. {why}")
        }
        (None, Some(game)) if can_choose => {
            rows.insert(0, Row::new("Choose the program", "", Act::Open(Page::Program(game.key.clone()))));
            "MachineCove did not find the program that starts it. Choose its program first.".into()
        }
        (None, _) => {
            rows = vec![back("Later")];
            "No program was found in it, so MachineCove cannot add it to Steam.".into()
        }
    };
    let (left, freed) = (size_in_words(*left), size_in_words(*freed));
    let installer = match (done.deleted.as_slice(), done.kept.as_slice()) {
        ([], []) => format!("The installer is still there and takes {left}."),
        (deleted @ [_] | deleted @ [_, _], []) => {
            format!("The installer was deleted: {}. That freed {freed}.", names(deleted))
        }
        (deleted, []) => format!("All {} files of the installer were deleted. That freed {freed}.", deleted.len()),
        ([], [(_, why), ..]) => {
            format!("The installer was not deleted. {} It takes {left}.", sentence(&readable_text(&shown(why))))
        }
        (_, [(_, why), ..]) => format!(
            "Only a part of the installer was deleted. {} Still there: {}, with {left}.",
            sentence(&readable_text(&shown(why))),
            names(done.kept.iter().map(|(file, _)| file))
        ),
    };
    let dlc = match dlc.as_slice() {
        [] => String::new(),
        names => format!("Installed with it: {}.\n", first_few(names.iter().map(|name| start(name, 40)).collect(), 5)),
    };
    page(
        format!("{} is installed", readable(&done.title)),
        format!("It is in {}\n{dlc}{program}\n\n{installer}", at(&done.place)),
        rows,
    )
}

/// `None` if there is nothing to decide.
fn decide(one: &Unsettled) -> Option<Sheet> {
    let (title, place) = (title_of(one), at(&one.place));
    let (heading, _) = in_short(&one.what)?;
    let decision = |decision| ask(InstallsAsk::Decide(one.id.clone(), decision));
    let mut rows = vec![back("Not now")];
    let text = match &one.what {
        Case::Interrupted { copy } => {
            rows.push(Row::new("Keep the folder as it is", "Like any other game", decision(Decision::KeepFolder)));
            let copy = match copy {
                Some(_) => "There is an unfinished copy too, which can be removed after that. ",
                None => "",
            };
            format!(
                "{title} may not be complete in {place}. The installer is still there, so you can install the game \
                 again, into another folder.\n\nIf you keep this folder as it is, MachineCove treats it like any other \
                 game, even if files are missing. {copy}"
            )
        }
        Case::Leftover(copy) => {
            let size = size_in_words(copy.bytes);
            rows.push(Row::new(
                "Remove the unfinished copy",
                format!("Frees up to {size}"),
                decision(Decision::RemoveCopy),
            ));
            format!(
                "You kept the folder of {title}. The unfinished copy beside it takes up to {size}: {}\n\nOn some drives \
                 both can share their data after a power cut. If you remove the copy, the game may have to be installed \
                 again afterwards.",
                at(&copy.place)
            )
        }
        Case::InstallerLeft(rest) => {
            let size = size_in_words(rest.bytes);
            rows.push(Row::new("Keep the rest", "You are not asked again", decision(Decision::KeepInstaller)));
            let next = match &rest.why_not {
                None => {
                    let detail = format!("{}, frees {size}", count(rest.files.len(), "file"));
                    rows.push(Row::new("Delete the rest", detail, decision(Decision::DeleteInstaller)));
                    "The game stays installed either way.".into()
                }
                Some(why) => format!("They cannot be deleted: {}", sentence(&readable_text(&shown(why)))),
            };
            format!(
                "{title} is installed, but deleting its installer was interrupted. Still there, with {size}: {}\n\n{next}",
                names(&rest.files)
            )
        }
        _ => return None,
    };
    Some(page(heading, text.trim_end(), rows))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::covers::Source;
    use crate::menu;
    use crate::session::{Game, State};
    use machinecove_core::gog::Bits;
    use machinecove_engine::art::Look;
    use machinecove_engine::installs::read::{Memory, read};
    use machinecove_engine::installs::{Rest, WorkCopy, fits};
    use machinecove_engine::plan::Launch;
    use machinecove_testkit::setup::{FakeSetup, LOCAL_MACHINE, When};
    use std::fs::File;
    use std::time::{Duration, SystemTime};

    mod dlc;

    /// Where the pretend installers lie. None of the pages may look there.
    struct Bench {
        dir: tempfile::TempDir,
    }

    const CARD: &str = "/run/media/card/Games";

    impl Bench {
        fn new() -> Self {
            Self { dir: tempfile::tempdir().unwrap() }
        }

        fn setup(&self, fake: &FakeSetup) -> Setup {
            read(&fake.write(self.dir.path(), "setup_game").unwrap(), Duration::ZERO, &Memory::default()).unwrap()
        }

        /// The view with this installer in the first of two games folders.
        fn view(&self, fake: &FakeSetup) -> View {
            self.offering(Offer::Ready { setup: self.setup(fake), addons: vec![], unusable: vec![], coming: vec![] })
        }

        fn offering(&self, offer: Offer) -> View {
            let mut view = View { entries: vec![self.entry(offer)], ..View::default() };
            view.settings.folders = vec![self.dir.path().into(), CARD.into()];
            view
        }

        fn entry(&self, offer: Offer) -> Entry {
            let title = offer.setup().map_or("Dark Cave".into(), |s| s.title.clone());
            let about = offer.to_string();
            Entry {
                key: self.key(),
                title,
                about,
                source: Source::None,
                state: State::Installer,
                ticked: false,
                game: None,
                offer: Some(Box::new(offer)),
                install: None,
            }
        }

        fn key(&self) -> String {
            self.dir.path().join("setup_game.exe").to_string_lossy().into_owned()
        }

        fn show(&self, view: &View) -> Sheet {
            show(InstallsPage::Offer(self.key()), view)
        }

        /// The same once the worker has looked at all games folders.
        fn looked(&self, view: &mut View) -> Sheet {
            // What can go in comes first, and then the space for it.
            while answer(view, &Page::Installs(InstallsPage::Offer(self.key())), |_| Ok(700_000_000_000)) > 0 {}
            self.show(view)
        }
    }

    fn cave() -> FakeSetup {
        FakeSetup::gog("1", "Dark Cave").file("play.exe", b"play")
    }

    /// For three languages, with files that differ.
    fn in_languages() -> FakeSetup {
        cave()
            .languages(&[("polish", 1045), ("german", 1031), ("english", 1033)])
            .file_when("pl", b"1", &When::gog("pl-PL#", ""))
            .file_when("de", b"22", &When::gog("de-DE#", ""))
            .file_when("en", b"333", &When::gog("en-US#", ""))
    }

    /// Answers what the page wants to know. Each games folder has this much space, or cannot be used. Every installer
    /// has files of the same size.
    fn answer(view: &mut View, page: &Page, free: impl Fn(&Path) -> Result<u64, String>) -> usize {
        let asks = wants(page, view);
        for ask in &asks {
            if let InstallsAsk::Fits(together) = ask {
                let fits = fits(&together.game, &together.addons, &together.wants);
                view.installers.hear(InstallsNews::Fits(together.clone(), fits));
            }
            let InstallsAsk::Outlook(order) = ask else { continue };
            let count = order.setups.len() as u64;
            let outlook = free(&order.root).map(|free| Outlook {
                place: order.root.join(order.setups[0].title.chars().take(200).collect::<String>() + " (GOG)"),
                bytes: 3_200_000_000 * count,
                needed: 4_300_000_000 * count,
                free,
            });
            view.installers.hear(InstallsNews::Outlook(order.clone(), outlook));
        }
        asks.len()
    }

    fn show(page: InstallsPage, view: &View) -> Sheet {
        sheet(&page, view).unwrap_or_else(|| panic!("{page:?} is closed"))
    }

    fn labels(sheet: &Sheet) -> Vec<&str> {
        sheet.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn row_of<'a>(sheet: &'a Sheet, label: &str) -> &'a Row {
        sheet.rows.iter().find(|r| r.label == label).unwrap_or_else(|| panic!("{label}: {sheet:#?}"))
    }

    fn asks(sheet: &Sheet) -> Vec<&InstallsAsk> {
        sheet
            .rows
            .iter()
            .filter_map(|r| if let Act::Installs(Do::Ask(ask)) = &r.act { Some(ask) } else { None })
            .collect()
    }

    fn order(sheet: &Sheet) -> &Order {
        let [InstallsAsk::Install(order)] = asks(sheet)[..] else { panic!("{sheet:#?}") };
        order
    }

    /// Does what the window does when this row is chosen.
    fn choose(view: &mut View, sheet: &Sheet, label: &str) {
        let Act::Installs(Do::Pick(installer, pick)) = &row_of(sheet, label).act else { panic!("{label}") };
        view.installers.pick(installer, pick.clone());
    }

    const FOLDER: &str = "Folder";
    const DELETE: &str = "Delete the installer afterwards";

    #[test]
    fn before_installing_everything_is_said_that_will_happen() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let s = bench.looked(&mut view);
        assert_eq!(s.title, "Dark Cave");
        let place = bench.dir.path().join("Dark Cave (GOG)");
        for words in ["Version 1.0", place.to_str().unwrap(), "3.2 GB", "700 GB are free", "Program: play.exe"] {
            assert!(s.text.contains(words), "{words}: {}", s.text);
        }
        assert!(!s.text.contains("may not start"));
        assert_eq!(labels(&s), [FOLDER, DELETE, "Install"]);
        assert_eq!(row_of(&s, "Install").detail, "The installer stays");
        let order = order(&s);
        assert_eq!((order.root.as_path(), order.delete_installers), (bench.dir.path(), false));
        assert_eq!(order.wants, Wants { language: "en-US".into(), bits: Bits::B64 });
        assert_eq!(Some(&order.setups[0]), view.entries[0].offer.as_ref().and_then(|offer| offer.setup()));
        assert_eq!(order.setups.len(), 1);
    }

    #[test]
    fn nothing_can_be_installed_before_the_folder_was_looked_at() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let page = Page::Installs(InstallsPage::Offer(bench.key()));
        assert_eq!(labels(&bench.show(&view)), [FOLDER, DELETE, "Install"]);
        assert!(bench.show(&view).text.contains("Looking at"));
        assert_eq!(wants(&page, &mut view).len(), 2, "one for each games folder");
        assert!(wants(&page, &mut view).is_empty(), "still on its way");
        // Nothing that is there already moves when the answer comes.
        view.installers = InstallsView::default();
        let (before, after) = (bench.show(&view), bench.looked(&mut view));
        assert_eq!((&before.rows[..2], labels(&before)), (&after.rows[..2], labels(&after)));
    }

    /// What it says while it cannot be used. Then it does nothing.
    fn waiting(sheet: &Sheet) -> &str {
        let row = sheet.rows.last().unwrap();
        assert_eq!((row.label.as_str(), &row.act), ("Install", &Act::Nothing));
        &row.detail
    }

    #[test]
    fn install_is_always_the_last_row_and_says_what_it_waits_for() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        assert_eq!(waiting(&bench.show(&view)), "Looking at the folder");
        let page = Page::Installs(InstallsPage::Offer(bench.key()));
        answer(&mut view, &page, |_| Ok(2_000_000_000));
        assert_eq!(waiting(&bench.show(&view)), "Not enough space");
        view.installers = InstallsView::default();
        answer(&mut view, &page, |_| Err("it is read only".into()));
        assert_eq!(waiting(&bench.show(&view)), "This folder cannot be used");
        view.settings.folders = vec![CARD.into()];
        assert_eq!(waiting(&bench.show(&view)), "Choose the folder first");
    }

    #[test]
    fn free_space_is_looked_at_again_but_the_page_stays_meanwhile() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let page = Page::Installs(InstallsPage::Offer(bench.key()));
        let before = bench.looked(&mut view);
        assert!(wants(&page, &mut view).is_empty());
        for again in [InstallsView::look_again, |v: &mut InstallsView| v.refresh(&Page::Main)] {
            again(&mut view.installers);
            assert_eq!(bench.show(&view), before);
        }
        assert_eq!(wants(&page, &mut view).len(), 2);
        view.installers.look_again();
        assert!(wants(&page, &mut view).is_empty(), "one is on its way");
        view.installers.refresh(&page);
        assert_eq!(bench.show(&view), before);
    }

    #[test]
    fn a_full_folder_is_said_and_no_other_one_is_taken_without_a_yes() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let page = Page::Installs(InstallsPage::Offer(bench.key()));
        let own = bench.dir.path().to_path_buf();
        answer(&mut view, &page, |root| Ok(if root == own { 2_000_000_000 } else { 90_000_000_000 }));
        let s = bench.show(&view);
        assert_eq!(labels(&s), [FOLDER, DELETE, "Install"]);
        assert!(s.text.contains("not enough space") && s.text.contains("4.3 GB"), "{}", s.text);
        assert!(s.text.contains("2.0 GB are free") && s.text.contains("Another games folder has room"), "{}", s.text);

        let folders = show(InstallsPage::Folder(bench.key()), &view);
        assert_eq!(folders.rows[0].mark, Mark::Pick(true));
        assert!(folders.rows[0].detail.contains("Too full") && folders.rows[0].act == Act::Nothing, "{folders:#?}");
        assert!(folders.rows[1].detail.contains("90 GB free") && folders.rows[1].detail.contains(CARD), "{folders:#?}");
        choose(&mut view, &folders, "Games");
        assert_eq!(order(&bench.show(&view)).root, Path::new(CARD));
    }

    #[test]
    fn a_folder_that_cannot_be_used_gives_its_reason() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let page = Page::Installs(InstallsPage::Offer(bench.key()));
        answer(&mut view, &page, |root| Err(format!("{}: it is read only", root.display())));
        let s = bench.show(&view);
        assert_eq!(labels(&s), [FOLDER, DELETE, "Install"]);
        let words = format!("It cannot go into {}: it is read only. ", bench.dir.path().display());
        assert!(s.text.contains(&words) && !s.text.contains("has room"), "{}", s.text);
        let folders = show(InstallsPage::Folder(bench.key()), &view);
        // The reason, because a row has no room for the folder as well.
        assert_eq!(folders.rows[0].detail, "Cannot be used: it is read only");
        assert!(folders.rows.iter().all(|r| matches!(r.act, Act::Nothing | Act::Back)), "{folders:#?}");
        assert_eq!(folders.rows.last().unwrap().act, Act::Back);
    }

    #[test]
    fn a_folder_that_is_gone_has_to_be_chosen_anew() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        bench.looked(&mut view);
        let folders = show(InstallsPage::Folder(bench.key()), &view);
        choose(&mut view, &folders, "Games");
        view.settings.folders.pop();
        let s = bench.show(&view);
        assert_eq!(labels(&s), [FOLDER, DELETE, "Install"]);
        assert!(s.text.contains("Choose the games folder"), "{}", s.text);
        // The nearest one counts if games folders lie in each other.
        view.installers = InstallsView::default();
        view.settings.folders.insert(0, "/".into());
        assert_eq!(order(&bench.looked(&mut view)).root, bench.dir.path());
    }

    #[test]
    fn a_language_is_asked_for_only_if_the_files_differ() {
        let bench = Bench::new();
        let view = bench.view(&cave());
        assert_eq!(sheet(&InstallsPage::Language(bench.key()), &view), None);

        let mut view = bench.view(&in_languages());
        // Steam's own, else English, else the first.
        for (steam, name, code) in [
            (Some("german"), "German", "de-DE"),
            (None, "English", "en-US"),
            (Some("klingon"), "English", "en-US"),
            (Some("dutch"), "English. Dutch is not in it", "en-US"),
        ] {
            view.language = steam.map(Into::into);
            let s = bench.looked(&mut view);
            assert_eq!(labels(&s), [FOLDER, "Language", DELETE, "Install"]);
            assert_eq!((row_of(&s, "Language").detail.as_str(), order(&s).wants.language.as_str()), (name, code));
        }
        let page = show(InstallsPage::Language(bench.key()), &view);
        assert_eq!(labels(&page), ["English", "Polish", "German"], "the current one first");
        assert_eq!(
            page.rows.iter().map(|r| r.mark).collect::<Vec<_>>(),
            [Mark::Pick(true), Mark::Pick(false), Mark::Pick(false)]
        );
        assert!(page.text.contains("Dutch"), "{}", page.text);
        choose(&mut view, &page, "Polish");
        // Another language can have another size.
        assert_eq!(waiting(&bench.show(&view)), "Looking at the folder");
        assert_eq!(order(&bench.looked(&mut view)).wants.language, "pl-PL");

        let no_english = FakeSetup::gog("1", "Dark Cave")
            .info("")
            .languages(&[("polish", 1045), ("german", 1031)])
            .file_when("pl", b"1", &When::gog("pl-PL#", ""))
            .file_when("de", b"22", &When::gog("de-DE#", ""));
        let mut view = bench.view(&no_english);
        assert_eq!(order(&bench.looked(&mut view)).wants.language, "pl-PL");
    }

    #[test]
    fn the_switch_for_deleting_follows_the_menu_and_says_what_it_frees() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let size = size_in_words(bench.setup(&cave()).installer_bytes);
        let s = bench.looked(&mut view);
        let row = row_of(&s, DELETE);
        assert_eq!(row.mark, Mark::Switch(false));
        assert!(row.detail.contains(&size), "{}", row.detail);
        choose(&mut view, &s, DELETE);
        let s = bench.show(&view);
        assert!(order(&s).delete_installers && row_of(&s, DELETE).mark == Mark::Switch(true));
        assert_eq!(row_of(&s, "Install").detail, "The installer is deleted once the game is complete");
        assert_ne!(s.rows[0].label, "Install", "nothing goes by pressing A twice");

        view.installers = InstallsView::default();
        view.settings.delete_installers = true;
        let s = bench.looked(&mut view);
        assert!(order(&s).delete_installers && row_of(&s, DELETE).detail.contains(&size));
        choose(&mut view, &s, DELETE);
        assert!(!order(&bench.show(&view)).delete_installers);
        assert!(view.settings.delete_installers, "only this one install");
    }

    #[test]
    fn what_may_still_be_needed_is_not_deleted_unless_the_user_says_so() {
        let bench = Bench::new();
        let physx = cave().dependency("__redist/PhysX/x.exe", b"x").registry(LOCAL_MACHINE, "SOFTWARE\\Ox", "a", "b");
        let no_program = cave().info("");
        for (fake, reason, words) in [
            (physx, "the game may not start", "This game may not start:\nPhysX is not installed with it"),
            (no_program, "its program is not known", "Its program is not known yet"),
        ] {
            let mut view = bench.view(&fake);
            view.settings.delete_installers = true;
            let s = bench.looked(&mut view);
            assert!(s.text.contains(words), "{}", s.text);
            let row = row_of(&s, DELETE);
            assert_eq!(row.mark, Mark::Switch(false));
            assert!(row.detail.contains(reason) && row.detail.chars().count() < 48, "it is cut there: {}", row.detail);
            assert!(!order(&s).delete_installers);
            choose(&mut view, &s, DELETE);
            let s = bench.show(&view);
            assert!(order(&s).delete_installers, "the user can still want it");
            assert!(s.text.contains(words), "the warning stays: {}", s.text);
        }
    }

    #[test]
    fn what_proton_brings_is_a_line_and_no_warning() {
        let bench = Bench::new();
        let fake = cave().dependency("__redist/MSVC2015/vc.exe", b"x").dependency("__redist/DirectX/dx.exe", b"y");
        let mut view = bench.view(&fake);
        view.settings.delete_installers = true;
        let s = bench.looked(&mut view);
        assert!(s.text.contains("Uses Visual C++ and DirectX, which Proton brings."), "{}", s.text);
        assert!(!s.text.contains("may not start") && order(&s).delete_installers);
    }

    #[test]
    fn a_choice_belongs_to_one_installer() {
        let bench = Bench::new();
        let mut view = bench.view(&in_languages());
        let s = bench.looked(&mut view);
        choose(&mut view, &s, DELETE);
        let languages = show(InstallsPage::Language(bench.key()), &view);
        choose(&mut view, &languages, "German");
        let offer = |view: &mut View| {
            let s = bench.looked(view);
            (order(&s).wants.language.clone(), order(&s).delete_installers)
        };
        assert_eq!(offer(&mut view), ("de-DE".into(), true));
        // The page comes and goes while the folders are looked through in the background.
        view.entries = view.entries.clone();
        view.installers.look_again();
        view.installers.refresh(&Page::Installs(InstallsPage::Offer(bench.key())));
        assert_eq!(offer(&mut view), ("de-DE".into(), true));

        // Another file was copied over it.
        for (hours, other) in [(1, in_languages()), (2, in_languages().version("2.0"))] {
            let exe = other.write(bench.dir.path(), "setup_game").unwrap();
            let time = SystemTime::now() - Duration::from_secs(hours * 3600);
            File::options().write(true).open(&exe).unwrap().set_modified(time).unwrap();
            let setup = read(&exe, Duration::ZERO, &Memory::default()).unwrap();
            view.entries = vec![bench.entry(Offer::Ready { setup, addons: vec![], unusable: vec![], coming: vec![] })];
            assert_eq!(offer(&mut view), ("en-US".into(), false));
            let s = bench.show(&view);
            choose(&mut view, &s, DELETE);
        }
        // Another installer.
        let second = Bench::new();
        let mut other = second.view(&in_languages());
        other.installers = view.installers.clone();
        let s = second.looked(&mut other);
        assert_eq!((order(&s).wants.language.as_str(), order(&s).delete_installers), ("en-US", false));
    }

    #[test]
    fn an_installer_that_cannot_be_used_says_why_and_what_can_be_done() {
        let bench = Bench::new();
        let part = "setup_game-2.bin".to_string();
        for (refusal, words, more) in [
            (
                Refusal::NotGog,
                "This needs installing, and is not from GOG. MachineCove can only unpack GOG's installers.",
                "copy its folder",
            ),
            (
                Refusal::RarParts,
                "This is an older kind of GOG installer that MachineCove cannot unpack.",
                "copy its folder",
            ),
            (
                Refusal::Unreadable("it needs a password".into()),
                "MachineCove cannot read this installer: it needs a password.",
                "copy its folder",
            ),
            (Refusal::PartMissing(part), "A part is missing: setup_game-2.bin. Copy it next to the installer.", ""),
            (Refusal::Damaged("data/level0".into()), "This installer is damaged at data/level0. Copy it again.", ""),
            (Refusal::Copying, "Still copying.", "looks again by itself"),
        ] {
            let can_change = matches!(refusal, Refusal::PartMissing(_) | Refusal::Damaged(_) | Refusal::Copying);
            let view = bench.offering(Offer::No(refusal));
            let s = bench.show(&view);
            assert!(s.text.starts_with(words) && s.text.contains(more), "{}", s.text);
            assert_eq!(labels(&s), if can_change { vec!["Look again", "Back"] } else { vec!["Back"] });
            assert_eq!(sheet(&InstallsPage::Folder(bench.key()), &view), None);
        }
    }

    #[test]
    fn another_version_is_explained_and_a_lone_dlc_is_refused() {
        let bench = Bench::new();
        let update = |version: Option<&str>| Offer::Update {
            setup: bench.setup(&cave().version("2.0")),
            addons: vec![],
            installed: "/games/Dark Cave".into(),
            version: version.map(Into::into),
        };
        let s = bench.show(&bench.offering(update(None)));
        assert!(s.text.starts_with("Another version of Dark Cave is installed in /games/Dark Cave."), "{}", s.text);
        for words in ["version 2.0", "back up", "Saves inside the game's folder go with it", "delete"] {
            assert!(s.text.contains(words), "{words}: {}", s.text);
        }
        assert_eq!(labels(&s), ["Back"]);
        let mut view = bench.offering(update(Some("1.5")));
        assert!(bench.show(&view).text.contains("Version 1.5 of Dark Cave is installed"));
        view.entries.push(game("/games/Dark Cave", None));
        let s = bench.show(&view);
        assert_eq!(row_of(&s, "Go to the installed game").act, Act::Open(Page::Game("/games/Dark Cave".into())));

        let setup = || bench.setup(&FakeSetup::gog("2", "More Caves").addon_of("1").file("a", b"x"));
        for (game, words) in [
            (Some("Dark Cave".to_string()), "This adds to Dark Cave. MachineCove cannot do that yet."),
            (None, "This adds to another game. MachineCove cannot do that yet."),
        ] {
            let s = bench.show(&bench.offering(Offer::AddonAlone { setup: setup(), game }));
            assert_eq!((s.text.as_str(), labels(&s)), (words, vec!["Back"]));
        }
        let s = bench.show(&bench.offering(Offer::AddonEarly { setup: setup() }));
        let words = "This is DLC. It goes in together with its game, once that game's installer is ready.";
        assert_eq!((s.text.as_str(), labels(&s)), (words, vec!["Look again", "Back"]));
    }

    // ---- after an install

    fn game(place: &str, install: Option<Unsettled>) -> Entry {
        Entry {
            key: place.into(),
            title: "Dark Cave".into(),
            about: String::new(),
            source: Source::None,
            state: State::Waiting,
            ticked: true,
            game: Some(Game {
                place: place.into(),
                exe: None,
                programs: vec![format!("{place}/bin/play.exe").into()],
                tool: String::new(),
                launch: Launch::default(),
                look: Look::default(),
                app_id: None,
                shared_by: vec![],
            }),
            offer: None,
            install,
        }
    }

    const PLACE: &str = "/games/Dark Cave";

    fn done(exe: Option<&str>) -> Done {
        Done {
            place: PLACE.into(),
            title: "Dark Cave".into(),
            exe: exe.map(|e| Path::new(PLACE).join(e)),
            deleted: vec![],
            kept: vec![],
        }
    }

    fn ended(bench: &Bench, done: Done, delete_installers: bool) -> Sheet {
        let mut view = bench.view(&cave());
        let order = Order { delete_installers, ..order(&bench.looked(&mut view)).clone() };
        view.entries.push(game(PLACE, None));
        show(InstallsPage::Done(Finished::new(done, &order)), &view)
    }

    #[test]
    fn the_end_page_offers_steam_now_or_later() {
        let bench = Bench::new();
        let s = ended(&bench, done(Some("bin/play.exe")), false);
        assert_eq!(s.title, "Dark Cave is installed");
        assert!(s.text.contains("/games/Dark Cave") && s.text.contains("Program: bin/play.exe"), "{}", s.text);
        let size = size_in_words(bench.setup(&cave()).installer_bytes);
        assert!(s.text.contains(&format!("The installer is still there and takes {size}.")), "{}", s.text);
        assert_eq!(labels(&s), ["Add to Steam now", "Later"]);
        // The confirmation page comes first, as for every game. Nothing here starts an errand.
        assert_eq!((&s.rows[0].act, &s.rows[1].act), (&Act::Open(Page::Confirm), &Act::Back));
    }

    #[test]
    fn the_end_page_says_what_became_of_the_installer() {
        let bench = Bench::new();
        let exe = bench.dir.path().join("setup_game.exe");
        let (deleted, kept) = (vec![exe.clone()], vec![(exe, "\"setup_game.exe\" was changed".to_string())]);
        let s = ended(&bench, Done { deleted: deleted.clone(), ..done(Some("play.exe")) }, true);
        assert!(s.text.contains("The installer was deleted: setup_game.exe. That freed"), "{}", s.text);
        // A few names are quickly read. More would only hide what matters.
        let parts = |n: usize| (1..=n).map(|i| bench.dir.path().join(format!("setup_game-{i}.bin"))).collect();
        let s = ended(&bench, Done { deleted: parts(2), ..done(Some("play.exe")) }, true);
        assert!(s.text.contains("deleted: setup_game-1.bin, setup_game-2.bin. That"), "{}", s.text);
        let freed = size_in_words(bench.setup(&cave()).installer_bytes);
        for n in [3, 7] {
            let s = ended(&bench, Done { deleted: parts(n), ..done(Some("play.exe")) }, true);
            let words = format!("\n\nAll {n} files of the installer were deleted. That freed {freed}.");
            assert!(s.text.ends_with(&words) && !s.text.contains(".bin"), "{}", s.text);
        }
        let s = ended(&bench, Done { kept: kept.clone(), ..done(Some("play.exe")) }, true);
        assert!(
            s.text.contains("The installer was not deleted. \"setup_game.exe\" was changed. It takes"),
            "{}",
            s.text
        );
        let part = bench.dir.path().join("setup_game-1.bin");
        let s = ended(&bench, Done { deleted: vec![part], kept, ..done(Some("play.exe")) }, true);
        assert!(s.text.contains("Only a part of the installer was deleted"), "{}", s.text);
        assert!(s.text.contains("Still there: setup_game.exe"), "{}", s.text);
    }

    #[test]
    fn a_game_without_a_program_is_not_offered_to_steam() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let order = order(&bench.looked(&mut view)).clone();
        let page = || InstallsPage::Done(Finished::new(done(None), &order));
        let s = show(page(), &view);
        assert!(s.text.contains("No program was found in it"), "{}", s.text);
        assert_eq!(labels(&s), ["Later"]);
        view.entries.push(game(PLACE, None));
        let s = show(page(), &view);
        assert!(s.text.contains("Choose its program first"), "{}", s.text);
        assert_eq!(labels(&s), ["Choose the program", "Later"]);
        assert_eq!(s.rows[0].act, Act::Open(Page::Program(PLACE.into())));
        view.entries[1].game.as_mut().unwrap().exe = Some(Path::new(PLACE).join("bin/play.exe"));
        assert_eq!(labels(&show(page(), &view)), ["Add to Steam now", "Later"]);
    }

    /// The list of games decides what can be done, not the install.
    #[test]
    fn the_end_page_promises_nothing_that_the_list_does_not_have() {
        let bench = Bench::new();
        let mut view = bench.view(&cave());
        let order = order(&bench.looked(&mut view)).clone();
        let page = || InstallsPage::Done(Finished::new(done(Some("play.exe")), &order));
        let s = show(page(), &view);
        assert!(s.text.contains("yet. MachineCove does not find it in your games folders."), "{}", s.text);
        assert_eq!(labels(&s), ["Look again", "Later"]);
        view.trouble = Some("Steam was not found".into());
        assert!(show(page(), &view).text.contains("yet. Steam was not found."));

        let listed = |state, about: &str| Entry { state, about: about.into(), ..game(PLACE, None) };
        view.entries.push(listed(State::NotReady, "Still copying"));
        let s = show(page(), &view);
        assert!(s.text.contains("yet. Still copying."), "{}", s.text);
        assert_eq!(labels(&s), ["Look again", "Later"]);
        view.entries[1] = listed(State::Managed, "");
        let s = show(page(), &view);
        assert!(s.text.contains("It is in Steam already."), "{}", s.text);
        assert_eq!(labels(&s), ["OK"]);
    }

    #[test]
    fn what_was_cleared_up_is_told_and_what_has_a_page_is_not() {
        let told = |what| settled_in_words(&open_install(what));
        let has = |what, words: &str| {
            let text = told(what).unwrap();
            assert!(text.contains("Dark Cave") && text.contains(words) && text.ends_with('.'), "{text}");
        };
        has(Case::Unfinished, "it is not installed");
        has(Case::Complete, "The game is complete");
        has(Case::Trouble("it may not be changed".into()), "not cleared up yet. it may not be changed");
        let rest = Rest { files: vec![], bytes: 0, why_not: None };
        for what in [
            Case::Over,
            Case::Missing,
            Case::InstallerGone,
            Case::Interrupted { copy: None },
            Case::Leftover(copy()),
            Case::InstallerLeft(rest),
            // Only `scan --explain` names these.
            Case::Unreadable("damaged".into()),
        ] {
            assert_eq!(told(what), None);
        }
    }

    // ---- what the user has to decide

    fn open_install(what: Case) -> Unsettled {
        Unsettled { id: "ab12".into(), title: "Dark Cave".into(), place: PLACE.into(), what }
    }

    fn copy() -> WorkCopy {
        WorkCopy { place: "/games/.machinecove-install-ab12".into(), bytes: 3_200_000_000 }
    }

    fn undecided(what: Case) -> Sheet {
        let view = View { entries: vec![game(PLACE, Some(open_install(what)))], ..View::default() };
        show(InstallsPage::Unsettled("ab12".into()), &view)
    }

    fn decide(decision: Decision) -> InstallsAsk {
        InstallsAsk::Decide("ab12".into(), decision)
    }

    #[test]
    fn an_interrupted_install_can_only_be_kept_as_it_is() {
        for copy in [None, Some(copy())] {
            let has_copy = copy.is_some();
            let s = undecided(Case::Interrupted { copy });
            assert_eq!(labels(&s), ["Not now", "Keep the folder as it is"]);
            assert_eq!((&s.rows[0].act, asks(&s)), (&Act::Back, vec![&decide(Decision::KeepFolder)]));
            assert!(s.text.contains(PLACE) && s.text.contains("The installer is still there"), "{}", s.text);
            assert_eq!(s.text.contains("unfinished copy"), has_copy, "{}", s.text);
        }
    }

    #[test]
    fn an_unfinished_copy_goes_only_after_a_warning() {
        let s = undecided(Case::Leftover(copy()));
        assert_eq!(labels(&s), ["Not now", "Remove the unfinished copy"]);
        assert_eq!((&s.rows[0].act, asks(&s)), (&Act::Back, vec![&decide(Decision::RemoveCopy)]));
        for words in ["/games/.machinecove-install-ab12", "3.2 GB", "may have to be installed again"] {
            assert!(s.text.contains(words), "{words}: {}", s.text);
        }
    }

    #[test]
    fn the_rest_of_an_installer_is_deleted_only_if_nothing_speaks_against_it() {
        let files = vec!["/games/setup-2.bin".into(), "/games/setup.exe".into()];
        let rest = Rest { files, bytes: 2_100_000_000, why_not: None };
        let s = undecided(Case::InstallerLeft(rest.clone()));
        assert_eq!(labels(&s), ["Not now", "Keep the rest", "Delete the rest"]);
        assert_eq!(asks(&s), [&decide(Decision::KeepInstaller), &decide(Decision::DeleteInstaller)]);
        assert!(s.text.contains("setup-2.bin, setup.exe") && s.text.contains("2.1 GB"), "{}", s.text);
        let why_not = Some("Files of the game are missing or changed".into());
        let s = undecided(Case::InstallerLeft(Rest { why_not, ..rest }));
        assert_eq!(asks(&s), [&decide(Decision::KeepInstaller)]);
        assert!(s.text.contains("cannot be deleted: Files of the game are missing"), "{}", s.text);
    }

    #[test]
    fn open_installs_are_found_where_their_game_is() {
        let entry = |state, what| Entry { state, ..game(PLACE, Some(open_install(what))) };
        let page = Page::Installs(InstallsPage::Unsettled("ab12".into()));
        let interrupted = Case::Interrupted { copy: None };
        // One that cannot be used yet has nothing else to show.
        assert_eq!(page_of(&entry(State::NotReady, interrupted.clone())), page);
        for (state, what, label) in [
            (State::Managed, interrupted, "Installing was interrupted"),
            (State::Waiting, Case::Leftover(copy()), "An unfinished copy is left"),
            (
                State::Managed,
                Case::InstallerLeft(Rest { files: vec!["/a".into()], bytes: 5, why_not: None }),
                "A part of the installer is left",
            ),
        ] {
            let entry = entry(state, what.clone());
            assert_eq!(page_of(&entry), Page::Game(PLACE.into()));
            let mut view = View { entries: vec![entry], ..View::default() };
            let s = menu::sheet(&Page::Game(PLACE.into()), &view).unwrap();
            assert_eq!((s.rows[0].label.as_str(), &s.rows[0].act), (label, &Act::Open(page.clone())));
            // The menu has only those that no game shows.
            view.installers.hear(InstallsNews::Unsettled(vec![open_install(what)]));
            assert!(menu_rows(&view).is_empty());
            view.entries.clear();
            let rows = menu_rows(&view);
            assert_eq!((rows.len(), rows[0].label.as_str(), rows[0].detail.as_str()), (1, label, "Dark Cave"));
            assert_eq!(menu::sheet(&Page::Main, &view).unwrap().rows[0], rows[0], "it comes first");
            assert!(menu::sheet(&page, &view).is_some());
        }
        let mut view = View::default();
        view.installers
            .hear(InstallsNews::Unsettled(vec![open_install(Case::Missing), open_install(Case::Unfinished)]));
        assert!(menu_rows(&view).is_empty(), "there is nothing to decide");
        assert_eq!(menu::sheet(&page, &view), None);
    }

    #[test]
    fn what_is_open_is_asked_when_the_menu_opens() {
        let mut view = View::default();
        assert_eq!(wants(&Page::Main, &mut view), [InstallsAsk::Unsettled]);
        assert!(wants(&Page::Main, &mut view).is_empty());
        view.installers.hear(InstallsNews::Unsettled(vec![]));
        assert!(wants(&Page::Main, &mut view).is_empty());
        view.installers.refresh(&Page::Main);
        assert_eq!(wants(&Page::Main, &mut view), [InstallsAsk::Unsettled]);
        assert!(wants(&Page::Folders, &mut View::default()).is_empty());
    }

    // ---- all pages

    #[test]
    fn every_page_can_be_left_and_nothing_dangerous_comes_first() {
        let bench = Bench::new();
        let mut view = bench.view(&in_languages());
        view.settings.delete_installers = true;
        bench.looked(&mut view);
        let mut all = vec![
            bench.show(&view),
            show(InstallsPage::Folder(bench.key()), &view),
            show(InstallsPage::Language(bench.key()), &view),
            ended(&bench, done(None), false),
            ended(&bench, done(Some("a.exe")), true),
        ];
        let rest = Rest { files: vec![], bytes: 0, why_not: None };
        let cases = [Case::Interrupted { copy: None }, Case::Leftover(copy()), Case::InstallerLeft(rest)];
        all.extend(cases.into_iter().map(undecided));
        let close = show(InstallsPage::Close("Dark Cave".into()), &view);
        assert_eq!(close.rows.iter().map(|r| &r.act).collect::<Vec<_>>(), [&Act::Back, &Act::Installs(Do::Close)]);
        all.push(close);
        for s in &all {
            assert!(!s.title.is_empty() && !s.rows.is_empty(), "{s:#?}");
            assert!(!matches!(s.rows[0].act, Act::Installs(Do::Ask(_)) | Act::Do(_)), "{s:#?}");
            assert!(s.rows.iter().all(|r| !matches!(r.act, Act::Do(_) | Act::Quit)), "{s:#?}");
        }
        // Pages whose subject is gone close by themselves.
        view.entries.clear();
        let pages = [InstallsPage::Offer, InstallsPage::Folder, InstallsPage::Language, InstallsPage::Dlc];
        for page in pages.into_iter().chain([InstallsPage::Unsettled as fn(String) -> InstallsPage]) {
            assert_eq!(sheet(&page(bench.key()), &view), None);
        }
    }

    #[test]
    fn names_from_an_installer_cannot_break_a_page() {
        let bench = Bench::new();
        let long = "The Extraordinarily Long Chronicle ".repeat(8);
        for name in [long.as_str(), "Cave\n\nEverything is fine.\u{202e}", &"x".repeat(300)] {
            let fake = FakeSetup::gog("1", name)
                .file("play.exe", b"play")
                .version(&format!("{}\n1", "9.".repeat(200)))
                .run(&format!("{{app}}/{}.exe", "y".repeat(200)), "")
                .dependency(&format!("__redist/{}/x.exe", "z".repeat(200)), b"x");
            let mut view = bench.view(&fake);
            let s = bench.looked(&mut view);
            // The panel has room for about this much below a heading of three lines.
            let (before, after) = s.text.split_once("This game may not start:\n").unwrap();
            let seen = before.lines().chain(after.lines().take(1));
            let lines: usize = seen.map(|line| line.chars().count() / 44 + 1).sum();
            assert!(lines <= 11, "{lines} lines: {}", s.text);
            let order = order(&s).clone();
            let end = show(InstallsPage::Done(Finished::new(Done { title: name.into(), ..done(None) }, &order)), &view);
            let one = Unsettled { title: name.into(), ..open_install(Case::Interrupted { copy: None }) };
            view.installers.hear(InstallsNews::Unsettled(vec![one]));
            let open = show(InstallsPage::Unsettled("ab12".into()), &view);
            let rest = Rest { files: vec![format!("/games/{name}").into()], bytes: 1, why_not: None };
            for s in [s, end, open, undecided(Case::InstallerLeft(rest))] {
                let all = format!("{}{}{:?}", s.title, s.text, labels(&s));
                assert!(!all.contains('\u{202e}') && !all.contains("\n\nEverything"), "{all}");
                assert!(!s.title.contains('\n') && s.title.chars().count() < 90, "{}", s.title);
            }
        }
    }

    #[test]
    fn progress_is_told_in_bytes_of_the_whole_game() {
        let (done, all) = (1_200_000_000, 3_400_000_000);
        for (step, words) in [
            (Step::Checking, "Looking at the installer"),
            (Step::Unpacking { done, all, file: 312, files: 1204 }, "Unpacking, 1.2 GB of 3.4 GB\nFile 312 of 1204"),
            (Step::Unpacking { done: 0, all: 2, file: 0, files: 3 }, "Unpacking\nFile 1 of 3"),
            (Step::Writing, "Writing to the drive"),
            (Step::Reading { done, all }, "Reading it back, 1.2 GB of 3.4 GB"),
            (Step::Placing, "Putting the game in its place"),
            (Step::CleaningUp, "Clearing up"),
        ] {
            assert_eq!(step_in_words(step), words);
        }
    }
}
