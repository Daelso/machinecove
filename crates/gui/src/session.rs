//! Everything that takes time or touches files, on a thread of its own. The window sends an [`Ask`] and
//! hears [`News`].

use crate::covers::Source;
use crate::installs::{self as pages, Finished, InstallsAsk, InstallsNews, InstallsView};
use crate::saves::{self, General, NoGeneral, SavesAsk, SavesNews, SavesView};
use machinecove_core::detect::Verdict;
use machinecove_core::shortcuts::{Field, Shortcuts};
use machinecove_engine::album::Album;
use machinecove_engine::apply;
use machinecove_engine::art::{self, Kind, Look, Match, Pick, picked};
use machinecove_engine::control::{LinuxSteam, Mode};
use machinecove_engine::cove::{self, Cove, Dressed};
use machinecove_engine::errand::{self, Errand};
use machinecove_engine::here;
use machinecove_engine::installs::read::Memory;
use machinecove_engine::installs::{self, Case, Installs, Unsettled};
use machinecove_engine::key::{self, Adopted, Keyring};
use machinecove_engine::library::Library;
use machinecove_engine::offer::Offer;
use machinecove_engine::plan::{Change, Launch, Plan, Status};
use machinecove_engine::saves::restore::{GivenUp, Settled};
use machinecove_engine::saves::store::Backup;
use machinecove_engine::saves::{Saves, Step, Subject, Trouble as SavesTrouble, Watch};
use machinecove_engine::scan::{ScanOptions, ScanResult, scan};
use machinecove_engine::settings::Settings;
use machinecove_engine::size::{free_space, size_in_words};
use machinecove_engine::steam::{Steam, Tool};
use machinecove_engine::web::{Download, Lookups, Trouble, Web};
use machinecove_engine::{Error, Result};
use std::cell::Cell;
use std::collections::BTreeSet;
use std::mem::{Discriminant, discriminant};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

/// While a game is still being copied, its folder is looked at this often.
const LOOK_AGAIN: Duration = Duration::from_secs(20);
/// Progress is told this often at most. A large install has thousands of steps each second.
const PAUSE: Duration = Duration::from_millis(100);
/// The heading from the moment the user cancels until everything is cleared up.
pub const CANCELLING: &str = "Cancelling";

#[derive(Debug, Clone)]
pub enum Ask {
    /// Look through the folders again.
    Scan,
    /// The same, without telling the user.
    LookAgain,
    /// Keep the new choices and work out what they change.
    Choose(Settings),
    /// The same for what the window notes by itself.
    Keep(Settings),
    Do(Errand),
    Update,
    Install(u32),
    Keyboard,
    /// Give the game in this folder other pictures.
    Dress(PathBuf, Wear),
    /// Take in the key from the user's text file.
    TakeKey,
    ForgetKey,
    Saves(SavesAsk),
    Installs(InstallsAsk),
}

/// What the user has to wait for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wait {
    pub title: String,
    pub text: String,
    pub can_stop: bool,
}

impl From<&str> for Wait {
    fn from(title: &str) -> Self {
        Self { title: title.into(), ..Self::default() }
    }
}

/// What the user picked for a game.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Wear {
    Automatic,
    Painted,
    /// A picture at this address, or in this file.
    Web(String),
    File(PathBuf),
    /// All pictures of this store game.
    Store(Match),
}

/// How something ended, for what the user hears. Its title or text may say more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ending {
    /// The user asked for it, and it is done.
    Well,
    /// The user asked for it, and it did not work.
    Badly,
    /// It was cancelled, or only tells something, or nobody asked.
    Quietly,
}

#[derive(Debug, Clone)]
pub enum News {
    View(Box<View>),
    /// The folders are being looked through.
    Looking(bool),
    /// Something the user has to wait for, or nothing.
    Busy(Option<String>),
    /// How far the work on saves or an install is.
    Step(Wait),
    Saves(Box<SavesNews>),
    Installs(Box<InstallsNews>),
    Note {
        title: String,
        text: String,
        ending: Ending,
    },
    /// What came of picking a picture. With the new choice for the game in this folder, unless it failed.
    Dressed {
        chosen: Option<Box<Settings>>,
        text: String,
    },
    /// What came of looking for a key, or of forgetting it.
    Key {
        has_key: bool,
        title: String,
        text: String,
        ending: Ending,
    },
    /// The helper takes over from here.
    Leave,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Stays the same while the game exists.
    pub key: String,
    pub title: String,
    pub about: String,
    pub source: Source,
    pub state: State,
    /// Will be in Steam after the next apply.
    pub ticked: bool,
    /// `None` for installers, and for shortcuts that are not MachineCove's business.
    pub game: Option<Game>,
    /// Set for an installer.
    pub offer: Option<Box<Offer>>,
    /// What the user has to decide about how it was installed.
    pub install: Option<Unsettled>,
}

impl Entry {
    /// Whether its tile is shown as something that is not to be had: not yet, not any more, or not at all.
    pub fn is_dim(&self) -> bool {
        match self.state {
            State::NotReady => true,
            State::Installer => !matches!(self.offer.as_deref(), Some(Offer::Ready { .. })),
            State::Waiting | State::Declined | State::Managed => !self.ticked,
            State::Theirs => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub place: PathBuf,
    pub exe: Option<PathBuf>,
    pub programs: Vec<PathBuf>,
    pub tool: String,
    pub launch: Launch,
    pub look: Look,
    /// Its number in Steam, which its saves are filed under. `None` if MachineCove never added it.
    pub app_id: Option<u32>,
    /// The accounts it was added for. All of them have the same saves.
    pub shared_by: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Could be added.
    Waiting,
    /// Not a game, but an installer.
    Installer,
    /// Could be added, but the user or Steam said no before.
    Declined,
    NotReady,
    Managed,
    /// In Steam, but added by the user.
    Theirs,
}

impl State {
    pub fn is_above(self) -> bool {
        matches!(self, Self::Waiting | Self::Installer | Self::Declined | Self::NotReady)
    }

    pub fn can_tick(self) -> bool {
        matches!(self, Self::Waiting | Self::Declined)
    }
}

/// All there is to show.
#[derive(Debug, Clone, Default)]
pub struct View {
    pub settings: Settings,
    pub entries: Vec<Entry>,
    pub users: Vec<(u32, String)>,
    pub user: u32,
    /// Steam's name for the language it is used in, if that is known.
    pub language: Option<String>,
    pub tools: Vec<Tool>,
    /// What the next apply does, in words.
    pub changes: Vec<String>,
    pub adds: usize,
    /// Games in Steam without a cover or other pictures.
    pub covers: usize,
    pub fingerprint: String,
    pub problems: Vec<String>,
    /// Proton versions to install first.
    pub installs: Vec<Tool>,
    pub missing: Vec<String>,
    /// Folders that could not be read, with the reason.
    pub unread: Vec<String>,
    /// What undo would take back.
    pub undo: Vec<String>,
    pub gaming: bool,
    pub own_entry: bool,
    pub has_key: bool,
    /// Why Steam cannot be used. Then only the settings are known.
    pub trouble: Option<String>,
    /// The window knows these two: whether folders are being looked through, and whether a keyboard is in use.
    pub looking: bool,
    pub keyboard: bool,
    /// So does it know these: what the pages about saves and installs have found out, and what time it is.
    pub saves: SavesView,
    pub installers: InstallsView,
    pub now: jiff::Zoned,
}

pub struct Session {
    send: Sender<Ask>,
    lookups: Lookups,
    /// The user wants the work on saves or the install to stop.
    stop: Arc<AtomicBool>,
}

impl Session {
    /// Also gives the settings as they were found. The window must start with these: it saves what it has.
    pub fn start(news: impl Fn(News) + Send + 'static) -> Result<(Self, Settings)> {
        let core = Core::new(here::data_folder()?, &here::cache_folder()?, &here::home()?, None)?;
        let found = core.settings.clone();
        Ok((Self::with(core, news), found))
    }

    /// Starts the worker.
    pub fn with(mut core: Core, news: impl Fn(News) + Send + 'static) -> Self {
        let (send, receive) = channel();
        let (lookups, stop) = (core.lookups.clone(), core.stop.clone());
        std::thread::spawn(move || {
            if let Some(report) = errand::take_report(&core.data) {
                let title = if report.worked { "Done" } else { "That did not work" };
                // Old news by now, and sound may not be back after the change of mode.
                news(News::Note { title: title.into(), text: report.text, ending: Ending::Quietly });
            }
            // Before anything can be started or looked at: saves may be only half in place.
            core.settle_quietly(&news);
            core.settle_installs(&news);
            // What the window asks first is not the user's wish.
            let mut is_first = true;
            loop {
                let ask = match receive.recv_timeout(LOOK_AGAIN) {
                    Ok(ask) => ask,
                    Err(RecvTimeoutError::Timeout) if will_change(&core.scans) => Ask::LookAgain,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                let is_by_itself = matches!(ask, Ask::LookAgain | Ask::Keep(_) | Ask::Keyboard);
                let was_asked = !std::mem::take(&mut is_first) && !is_by_itself;
                if let Err(e) = core.answer(ask, &news) {
                    let ending = if was_asked { Ending::Badly } else { Ending::Quietly };
                    news(News::Busy(None));
                    news(News::Note { title: "That did not work".into(), text: e.to_string(), ending });
                }
            }
        });
        Self { send, lookups, stop }
    }

    /// Without a worker: nothing that is asked happens.
    #[cfg(test)]
    pub fn deaf() -> Self {
        Self { send: channel().0, lookups: Lookups::new(false), stop: Arc::default() }
    }

    /// The switch that all parts of the window share.
    pub fn lookups(&self) -> &Lookups {
        &self.lookups
    }

    pub fn ask(&self, ask: Ask) {
        // At once, and not after whatever the worker is busy with.
        if let Ask::Choose(settings) | Ask::Keep(settings) = &ask {
            self.lookups.turn(settings.lookups);
        }
        let is_work = match &ask {
            Ask::Saves(ask) => ask.busy().is_some(),
            Ask::Installs(ask) => ask.busy().is_some(),
            _ => false,
        };
        // A Cancel was meant for the work before.
        if is_work {
            self.stop.store(false, Ordering::Relaxed);
        }
        let _ = self.send.send(ask);
    }

    /// Cancels the work on saves or the install, if it has not gone too far for that.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// A step of work that takes a while.
trait Stage: Copy {
    fn can_stop(self) -> bool;
    /// Whether this is as far as its part of the work gets.
    fn is_full(self) -> bool;
}

impl Stage for Step {
    fn can_stop(self) -> bool {
        self.can_stop()
    }

    fn is_full(self) -> bool {
        matches!(self, Self::Copying { done, all } | Self::Checking { done, all } | Self::Unpacking { done, all }
            if done == all)
    }
}

impl Stage for installs::Step {
    fn can_stop(self) -> bool {
        self.can_stop()
    }

    fn is_full(self) -> bool {
        match self {
            Self::Unpacking { done, all, file, files } => (done, file) == (all, files),
            Self::Reading { done, all } => done == all,
            _ => false,
        }
    }
}

/// What was told last: when, which part of the work, and whether that was at its end.
type Told<S> = (Instant, Discriminant<S>, bool);

/// Tells the window how far the work is, and hears of Cancel.
struct Teller<'a, S> {
    news: &'a dyn Fn(News),
    stop: &'a AtomicBool,
    pause: Duration,
    /// The heading and the text for a step.
    words: &'a dyn Fn(S) -> (String, String),
    told: Cell<Option<Told<S>>>,
    was_stopped: Cell<bool>,
}

impl<'a, S: Stage> Teller<'a, S> {
    fn new(
        news: &'a dyn Fn(News),
        stop: &'a AtomicBool,
        pause: Duration,
        words: &'a dyn Fn(S) -> (String, String),
    ) -> Self {
        Self { news, stop, pause, words, told: Cell::new(None), was_stopped: Cell::new(false) }
    }

    fn tell(&self, step: S) -> Result<()> {
        if step.can_stop() && self.stop.load(Ordering::Relaxed) {
            self.was_stopped.set(true);
            return Err(Error::new("Cancelled"));
        }
        let (kind, is_full) = (discriminant(&step), step.is_full());
        let is_worth_it =
            |(then, before, was_full): Told<S>| before != kind || is_full && !was_full || then.elapsed() >= self.pause;
        if self.told.get().is_none_or(is_worth_it) {
            self.told.set(Some((Instant::now(), kind, is_full)));
            let (title, text) = (self.words)(step);
            let title = if self.was_stopped.get() { CANCELLING.into() } else { title };
            (self.news)(News::Step(Wait { title, text, can_stop: step.can_stop() }));
        }
        Ok(())
    }
}

impl Watch for Teller<'_, Step> {
    fn step(&self, step: Step) -> Result<()> {
        self.tell(step)
    }
}

impl installs::Watch for Teller<'_, installs::Step> {
    fn step(&self, step: installs::Step) -> Result<()> {
        self.tell(step)
    }
}

/// For what is only looked up while a page is open.
struct Silent;

impl Watch for Silent {
    fn step(&self, _: Step) -> Result<()> {
        Ok(())
    }
}

/// What the worker knows and works with.
pub struct Core {
    data: PathBuf,
    settings: Settings,
    album: Album,
    lookups: Lookups,
    ring: Keyring,
    steam: Option<Steam>,
    scans: Vec<ScanResult>,
    /// Reading an installer takes a while, so each is only read once.
    installers: Arc<Memory>,
    stop: Arc<AtomicBool>,
    /// How often progress is told at most.
    pub pause: Duration,
    /// How long a file must not have changed to count as copied.
    pub settle: Duration,
}

impl Core {
    /// `None` for Steam means that it is looked for when it is needed.
    pub fn new(data: PathBuf, cache: &Path, home: &Path, steam: Option<Steam>) -> Result<Self> {
        let settings = Settings::load(&here::settings_file(&data))?;
        let lookups = Lookups::new(settings.lookups);
        Ok(Self {
            settings,
            album: Album::new(&data, cache, &lookups),
            lookups,
            ring: Keyring::new(&data, home),
            data,
            steam,
            scans: Vec::new(),
            installers: Arc::default(),
            stop: Arc::default(),
            pause: PAUSE,
            settle: ScanOptions::default().settle,
        })
    }

    fn answer(&mut self, ask: Ask, news: &dyn Fn(News)) -> Result<()> {
        match ask {
            Ask::Scan => self.rescan(news)?,
            Ask::LookAgain => self.look(),
            Ask::Choose(settings) | Ask::Keep(settings) => {
                let same_folders = settings.folders == self.settings.folders;
                settings.save(&here::settings_file(&self.data))?;
                self.settings = settings;
                if !same_folders {
                    self.rescan(news)?;
                }
            }
            Ask::Do(errand) => return self.run(&errand, news),
            Ask::Update => return update(news),
            Ask::Install(id) => return here::open_in_steam(&format!("steam://install/{id}")),
            Ask::Dress(place, wear) => return self.dress(&place, &wear, news),
            Ask::TakeKey => {
                self.take_key(news);
                return Ok(());
            }
            Ask::ForgetKey => {
                self.ring.forget()?;
                let text = "Covers you already picked stay.".into();
                news(News::Key { has_key: false, title: "The key is gone".into(), text, ending: Ending::Quietly });
                return Ok(());
            }
            Ask::Saves(ask) => {
                self.look_after(ask, news);
                return Ok(());
            }
            Ask::Installs(ask) => {
                self.look_after_installs(ask, news);
                return Ok(());
            }
            Ask::Keyboard => return here::open_in_steam("steam://open/keyboard"),
        }
        news(News::View(Box::new(self.view()?)));
        Ok(())
    }

    fn rescan(&mut self, news: &dyn Fn(News)) -> Result<()> {
        news(News::Looking(true));
        self.look();
        news(News::Looking(false));
        Ok(())
    }

    fn look(&mut self) {
        let (installers, settle) = (self.installers.clone(), self.settle);
        let options = ScanOptions { installers, settle, ..ScanOptions::usual(&self.data) };
        self.scans = scan(&self.settings.folders, &options);
    }

    fn steam(&mut self) -> Result<Steam> {
        if self.steam.is_none() {
            self.steam = Some(here::find_steam()?);
        }
        self.steam.clone().ok_or_else(|| Error::new("Steam was not found"))
    }

    fn user(&self, steam: &Steam) -> Result<u32> {
        let last = self.settings.user.or(Library::load(&cove::library(&self.data))?.last_user);
        Ok(here::usual_user(&steam.users()?, last)?.id)
    }

    fn with_cove<T>(&mut self, f: impl FnOnce(&Self, &Cove) -> Result<T>) -> Result<T> {
        let steam = self.steam()?;
        let (user, control) = (self.user(&steam)?, LinuxSteam::new(&steam.root));
        let (album, web) = (self.album.clone(), Web::brief(&self.lookups));
        f(self, &Cove { steam: &steam, user, data: &self.data, album: &album, web: &web, control: &control })
    }

    /// Whether there is a Steam that somebody has signed in to.
    fn check_steam(&mut self) -> Result<()> {
        let users = self.steam()?.users()?;
        here::usual_user(&users, None).map(drop)
    }

    fn view(&mut self) -> Result<View> {
        if let Err(e) = self.check_steam() {
            let has_key = self.ring.key().is_some();
            return Ok(View {
                settings: self.settings.clone(),
                trouble: Some(e.to_string()),
                has_key,
                ..View::default()
            });
        }
        self.with_cove(|core, cove| {
            let plan = cove.preview(&core.scans, &core.settings.options())?;
            let tools = cove.steam.tools().0;
            let used: BTreeSet<&str> = plan
                .changes
                .iter()
                .filter_map(|c| match c {
                    Change::Add { tool, .. } | Change::SetTool { to: tool, .. } => Some(tool.as_str()),
                    _ => None,
                })
                .collect();
            let list = std::fs::read(cove.steam.shortcuts_path(cove.user)).unwrap_or_default();
            let program = here::program().map(|p| format!("\"{}\"", p.display())).unwrap_or_default();
            let shortcuts = Shortcuts::parse(&list).map(|s| s.list()).unwrap_or_default();
            let users: Vec<(u32, String)> = cove.steam.users()?.into_iter().map(|u| (u.id, u.name)).collect();
            let mut entries = entries(&plan, &shortcuts, cove.steam, &tools, &core.settings);
            add_numbers(&mut entries, &Library::load(&cove.library())?, &users);
            Ok(View {
                settings: core.settings.clone(),
                entries,
                users,
                user: cove.user,
                language: cove.steam.language(),
                changes: in_words(&plan.changes, &tools),
                adds: plan.changes.iter().filter(|c| matches!(c, Change::Add { .. })).count(),
                covers: cove.wanting(&plan).len(),
                fingerprint: plan.fingerprint(),
                installs: tools
                    .iter()
                    .filter(|t| !t.installed && t.app_id.is_some() && used.contains(t.name.as_str()))
                    .cloned()
                    .collect(),
                tools,
                problems: plan.problems,
                missing: plan.missing,
                unread: core.scans.iter().filter_map(|s| s.problem.clone()).collect(),
                undo: apply::last_apply(cove.steam, &cove.backups()).map(|b| b.details.summary).unwrap_or_default(),
                gaming: cove.control.state()?.mode == Mode::Gaming,
                has_key: core.ring.key().is_some(),
                own_entry: shortcuts.iter().any(|s| s.exe == program),
                ..View::default()
            })
        })
    }

    /// Fetches and checks the picture first, so that a failure leaves everything as it was.
    fn dress(&mut self, place: &Path, wear: &Wear, news: &dyn Fn(News)) -> Result<()> {
        let before = self.settings.clone();
        let result = self.dressed(place, wear);
        news(News::Busy(None));
        match result {
            Ok(text) => {
                self.album.clear_shelf(self.settings.choices.values().map(|c| &c.look));
                news(News::Dressed { chosen: Some(Box::new(self.settings.clone())), text });
                news(News::View(Box::new(self.view()?)));
            }
            Err(e) => {
                if self.settings != before {
                    self.settings = before;
                    self.settings.save(&here::settings_file(&self.data))?;
                }
                news(News::Dressed { chosen: None, text: e.to_string() });
            }
        }
        Ok(())
    }

    fn dressed(&mut self, place: &Path, wear: &Wear) -> Result<String> {
        let shelf = self.album.shelf();
        let cover = match wear {
            Wear::Automatic | Wear::Store(_) => Pick::Automatic,
            Wear::Painted => Pick::Painted,
            Wear::File(path) => Pick::Picked(shelf.keep(&picked::from_file(path)?)?),
            Wear::Web(url) => {
                let bytes = Web::brief(&self.lookups).get(url, picked::LARGEST);
                let bytes =
                    bytes.map_err(|_| Error::new("The picture could not be fetched. Try again in a moment."))?;
                Pick::Picked(shelf.keep(&bytes.ok_or_else(|| Error::new("This picture is no longer there."))?)?)
            }
        };
        let look = &mut self.settings.choices.entry(place.to_path_buf()).or_default().look;
        look.cover = Some(cover);
        if let Wear::Store(game) = wear {
            look.store = Some(*game);
        }
        if let Wear::File(path) = wear {
            self.settings.picture_folder = path.parent().map(Path::to_path_buf);
        }
        self.settings.save(&here::settings_file(&self.data))?;
        self.with_cove(|core, cove| {
            let plan = cove.preview(&core.scans, &core.settings.options())?;
            Ok(match cove.dress(&plan, place)? {
                Dressed::NotYet => "It goes along when you add the game to Steam.".into(),
                Dressed::Theirs => {
                    return Err(Error::new("You set this cover in Steam, so it stays. Clear it in Steam first."));
                }
                Dressed::Done { shown, offline } => {
                    let first = if shown { "Steam shows it now." } else { "Steam shows it after its next start." };
                    let rest = match (offline, core.lookups.are_on()) {
                        (false, _) => "",
                        (true, true) => " Other pictures of this game follow once there is internet.",
                        (true, false) => " Looking online is off, so no other pictures were looked for.",
                    };
                    format!("{first}{rest}")
                }
            })
        })
    }

    fn take_key(&self, news: &dyn Fn(News)) {
        if !self.lookups.are_on() {
            let text = "Turn on \"Look for pictures online\" in the settings first. The key is tried there.".into();
            let (title, ending) = ("Looking online is off".into(), Ending::Quietly);
            news(News::Key { has_key: self.ring.key().is_some(), title, text, ending });
            return;
        }
        news(News::Busy(Some("Trying the key".into())));
        let result = self.ring.adopt(&Web::brief(&self.lookups));
        news(News::Busy(None));
        let ending = if matches!(result, Ok(Adopted::Yes)) { Ending::Well } else { Ending::Badly };
        let (title, text) = match result {
            Ok(Adopted::Yes) => (
                "The key works",
                format!("MachineCove keeps it where only you can read it, and deleted {}.", key::FILE),
            ),
            Ok(Adopted::NoFile) => ("No file found", format!("There is no {} in your home folder yet.", key::FILE)),
            Ok(Adopted::NotAKey) => {
                ("That is not a key", format!("{} should hold the key and nothing else.", key::FILE))
            }
            Err(Trouble::Refused) => (
                "The key does not work",
                format!("SteamGridDB did not accept the key in {}. Copy it again.", key::FILE),
            ),
            Err(_) => ("Not now", "SteamGridDB cannot be reached. The file stays, so try again later.".to_string()),
        };
        news(News::Key { has_key: self.ring.key().is_some(), title: title.into(), text, ending });
    }

    fn with_saves<T>(&mut self, f: impl FnOnce(&Saves, &dyn Fn(u32) -> Option<Subject>) -> Result<T>) -> Result<T> {
        let steam = self.steam()?;
        let (account, control) = (self.user(&steam)?, LinuxSteam::new(&steam.root));
        let library = Library::load(&cove::library(&self.data))?;
        let find = |app_id| {
            let game = library.games.iter().find(|g| g.app_id == app_id)?;
            let choice = self.settings.choices.get(&game.place);
            let title = choice.and_then(|c| c.title.as_ref()).or(game.title_edit.as_ref()).unwrap_or(&game.title);
            let store = match choice.and_then(|c| c.look.store) {
                Some(Match::App(id)) => Some(id),
                _ => None,
            };
            Some(Subject { app_id, title: title.clone(), place: game.place.clone(), store, account })
        };
        let saves = Saves {
            data: &self.data,
            media: Path::new(crate::menu::MEDIA),
            steam: &steam,
            playing: &|app_id| control.playing(app_id),
            free: &free_space,
            now: SystemTime::now(),
        };
        f(&saves, &find)
    }

    /// The same for one game, by its key.
    fn with_game<T>(&mut self, key: &str, f: impl FnOnce(&Saves, &Subject) -> Result<T>) -> Result<T> {
        let library = Library::load(&cove::library(&self.data))?;
        let app_id = library.games.iter().find(|g| g.place == Path::new(key)).map(|g| g.app_id);
        self.with_saves(|saves, find| {
            let game = app_id.and_then(find).ok_or_else(|| Error::new("This game is not in MachineCove's list."))?;
            f(saves, &game)
        })
    }

    fn general(&mut self) -> std::result::Result<General, NoGeneral> {
        self.look_up_general().map_err(|e| {
            let has_damaged_notes = self.with_saves(|saves, _| Ok(saves.has_damaged_notes())).unwrap_or_default();
            NoGeneral { why: e.to_string(), has_damaged_notes }
        })
    }

    fn look_up_general(&mut self) -> Result<General> {
        let keys = Library::load(&cove::library(&self.data))?.games;
        self.with_saves(|saves, _| {
            let key = |id: u32| keys.iter().find(|g| g.app_id == id).map(|g| g.place.to_string_lossy().into_owned());
            let spot = saves.spot()?;
            Ok(General {
                list: saves.list_state()?,
                spot: spot.path().to_path_buf(),
                is_own_spot: spot.is_own(),
                is_there: spot.is_there(),
                unfinished: saves
                    .unfinished()?
                    .into_iter()
                    .map(|(id, title)| (key(id).unwrap_or_else(|| id.to_string()), title))
                    .collect(),
            })
        })
    }

    /// Everything about saves. Answers in every case, because a page may be waiting for it.
    fn look_after(&mut self, ask: SavesAsk, news: &dyn Fn(News)) {
        let say = |what: SavesNews| news(News::Saves(Box::new(what)));
        let words = |e: Error| e.to_string();
        let stop = self.stop.clone();
        let is_restore = matches!(ask, SavesAsk::Restore { .. } | SavesAsk::Settle);
        let in_words = |step| (saves::step_in_words(step, is_restore), String::new());
        let teller = Teller::new(news, &stop, self.pause, &in_words);
        let is_lookup = ask.busy().is_none();
        let again = ask.clone();
        let mut ending = ask.ending();
        // The game it was about, the heading and the text.
        let result: std::result::Result<(Option<String>, &str, String), SavesTrouble> = match ask {
            SavesAsk::General => {
                return say(SavesNews::General(self.general()));
            }
            SavesAsk::Shelf(key) => {
                let shelf = self.with_game(&key, |saves, game| saves.backups(game.app_id));
                return say(SavesNews::Shelf(key, shelf.map_err(words)));
            }
            SavesAsk::Survey(key, added) => {
                let survey = self.with_game(&key, |saves, game| saves.survey(game, &added, &Silent));
                return say(SavesNews::Survey(key, survey.map_err(words)));
            }
            SavesAsk::Folders(key, root, path) => {
                let inside = self.with_game(&key, |saves, game| saves.folders(game, root, &path));
                return say(SavesNews::Folders(key, root, path, inside.map_err(words)));
            }
            SavesAsk::Compare(key, file) => {
                let compared =
                    self.with_game(&key, |saves, game| saves.compare(game, &pick(saves, game, &file)?, &Silent));
                return say(SavesNews::Compared(key, file, compared.map_err(words)));
            }
            SavesAsk::Measure(key, place) => {
                match self.with_game(&key, |saves, game| saves.measure(game, &place, &teller)) {
                    Ok(found) => return say(SavesNews::Measured(key, found)),
                    Err(e) => Err(e.into()),
                }
            }
            SavesAsk::BackUp { key, places, here } => self
                .with_game(&key, |saves, game| Ok(saves.back_up(game, &places, here, &teller)))
                .map_err(SavesTrouble::from)
                .flatten()
                .map(|backup| {
                    let (files, bytes) = backup.details.as_ref().map_or((0, 0), |d| (d.files.len(), d.bytes()));
                    let size = size_in_words(bytes);
                    let links = backup.details.as_ref().map_or(0, |d| d.skipped);
                    let mut text = format!("{}, {size}, read back and checked.", saves::count(files, "file"));
                    if links > 0 {
                        text += &format!(" {} left out.", saves::count(links, "link"));
                    }
                    (Some(key), "Backed up", format!("{text}\n\nIt is in {}.", folder_of(&backup.file)))
                }),
            SavesAsk::Restore { key, file, agreed, seen, here } => self
                .with_game(&key, |saves, game| {
                    let backup = pick(saves, game, &file)?;
                    Ok(saves.restore(game, &backup, &agreed, &seen, here, &teller))
                })
                .map_err(SavesTrouble::from)
                .flatten()
                .map(|done| {
                    let mut text = String::from("The saves from the backup are in place.");
                    if done.safety.is_some() {
                        text += " What was there before is kept as a save backup.";
                    }
                    if done.found.is_some() {
                        text += "\n\nThe game wrote to its saves at the last moment. That is kept as another backup.";
                    }
                    if !done.is_clean {
                        text += "\n\nA little is left to clear up. MachineCove does that when it opens the next time.";
                    }
                    (Some(key), "Restored", text)
                }),
            SavesAsk::Keep(key, file) => self
                .with_game(&key, |saves, game| saves.keep(game.app_id, &pick(saves, game, &file)?))
                .map(|_| {
                    (Some(key), "Kept", "It is one of your own backups now, and stays until you delete it.".into())
                })
                .map_err(Into::into),
            SavesAsk::Delete(key, file) => self
                .with_game(&key, |saves, game| saves.delete(game.app_id, &pick(saves, game, &file)?))
                .map(|()| (Some(key), "Deleted", "The save backup is gone.".into()))
                .map_err(Into::into),
            SavesAsk::Settle => self
                .settle(&teller)
                .map(|(text, is_over)| {
                    if !is_over {
                        ending = Ending::Badly;
                    }
                    (None, if is_over { "Done" } else { "Not finished yet" }, text.join("\n"))
                })
                .map_err(Into::into),
            SavesAsk::GiveUp(key, without_copy) => {
                let library = Library::load(&cove::library(&self.data)).unwrap_or_default();
                let known = library.games.iter().find(|g| g.place == Path::new(&key)).map(|g| g.app_id);
                let app_id = known.or(key.parse().ok()).ok_or_else(|| Error::new("This game is not known."));
                let done = app_id.and_then(|id| self.with_saves(|saves, _| saves.give_up(id, without_copy)));
                let more = match &done {
                    Err(_) => String::new(),
                    Ok(GivenUp::Missing(copy)) => return say(SavesNews::CopyMissing(key, copy.clone())),
                    Ok(GivenUp::Kept(all)) => match all.as_slice() {
                        [] => "There was no copy from before it.".into(),
                        [one] => {
                            format!("The copy from before it is one of your own backups now, in {}.", folder_of(one))
                        }
                        [one, ..] => {
                            format!("All copies from before a restore are your own backups now, in {}.", folder_of(one))
                        }
                    },
                    Ok(GivenUp::Without(copy)) => {
                        format!("If the copy in {} turns up, it becomes one of your own backups.", folder_of(copy))
                    }
                };
                let text = format!("MachineCove does not try to finish this restore any more. {more}");
                done.map(|_| (Some(key), "Left as it is", text)).map_err(Into::into)
            }
            SavesAsk::NewNotes => {
                self.with_saves(|s, _| s.start_new_notes()).map(|()| (None, "", String::new())).map_err(Into::into)
            }
            SavesAsk::FetchList => self
                .with_saves(|saves, _| saves.fetch_list(&Leavable(&teller)))
                .map(|()| (None, "", String::new()))
                .map_err(Into::into),
            SavesAsk::DeclineList => {
                self.with_saves(|s, _| s.decline_list()).map(|()| (None, "", String::new())).map_err(Into::into)
            }
            SavesAsk::ForgetList => {
                self.with_saves(|s, _| s.forget_list()).map(|()| (None, "", String::new())).map_err(Into::into)
            }
            SavesAsk::ChooseSpot(folder) => self
                .with_saves(|saves, _| saves.choose_spot(&folder))
                .map(|()| (None, "", String::new()))
                .map_err(Into::into),
            SavesAsk::OwnSpot => {
                self.with_saves(|s, _| s.use_own_spot()).map(|()| (None, "", String::new())).map_err(Into::into)
            }
        };
        debug_assert!(!is_lookup, "a page waits for an answer of another kind");
        say(SavesNews::General(self.general()));
        let (key, title, text, worked) = match result {
            Ok((key, title, text)) => (key, title, text, true),
            Err(_) if teller.was_stopped.get() => {
                ending = Ending::Quietly;
                (None, "Cancelled", "Your saves are as they were.".into(), false)
            }
            Err(SavesTrouble::DriveMissing(path)) => return say(SavesNews::DriveMissing(path, here_this_once(again))),
            Err(SavesTrouble::Other(e)) => {
                ending = Ending::Badly;
                (None, "That did not work", e.to_string(), false)
            }
        };
        say(SavesNews::Done { key, title: title.into(), text, worked, ending });
    }

    /// Finishes interrupted restores, and says what came of each.
    fn settle(&mut self, watch: &dyn Watch) -> Result<(Vec<String>, bool)> {
        let all = self.with_saves(|saves, find| saves.settle_all(find, watch))?;
        let is_over = all.iter().all(|(_, settled)| matches!(settled, Ok(s) if !matches!(s, Settled::Waiting(_))));
        let kept = |file: &Path| format!("kept as a save backup in {}.", folder_of(file));
        let text = all
            .into_iter()
            .map(|(title, settled)| {
                let title = if title.is_empty() { "a game".to_string() } else { title };
                match settled {
                    Ok(Settled::Nothing | Settled::Finished { found: None }) => {
                        format!("The restore of {title} is cleared up.")
                    }
                    Ok(Settled::PutBack { found }) => {
                        let more = found.map(|f| format!(" What turned up there meanwhile is {}", kept(&f)));
                        let more = more.unwrap_or_default();
                        format!(
                            "The restore of {title} was interrupted. The saves from before it are back in place.{more}"
                        )
                    }
                    Ok(Settled::Finished { found: Some(f) }) => {
                        format!("The restore of {title} is cleared up. What no other backup had is {}", kept(&f))
                    }
                    Ok(Settled::Waiting(why)) => format!("The restore of {title} is not finished yet. {why}"),
                    Err(e) => format!("The restore of {title} could not be finished yet. {e}"),
                }
            })
            .collect();
        Ok((text, is_over))
    }

    /// The same when MachineCove opens. Says nothing if there was nothing to do.
    fn settle_quietly(&mut self, news: &dyn Fn(News)) {
        let is_open = std::fs::read_dir(self.data.join("restores")).is_ok_and(|mut all| all.next().is_some());
        if !is_open {
            return;
        }
        // Nobody can cancel this: it puts saves back.
        let never = AtomicBool::new(false);
        let words = |step| (saves::step_in_words(step, true), String::new());
        let teller = Teller::new(news, &never, self.pause, &words);
        let text = self.settle(&teller).map_or_else(|e| vec![e.to_string()], |(text, _)| text);
        news(News::Busy(None));
        if !text.is_empty() {
            let (title, text) = ("An unfinished restore".into(), text.join("\n"));
            news(News::Note { title, text, ending: Ending::Quietly });
        }
    }

    fn installs(&self) -> Installs<'_> {
        Installs { data: &self.data, folders: &self.settings.folders, free: &free_space, now: &SystemTime::now }
    }

    /// Most people never install anything here. Then not even a file for the lock has to be made.
    fn has_installs(&self) -> bool {
        !matches!(std::fs::exists(self.data.join("installs")), Ok(false))
    }

    /// Clears up after interrupted installs when MachineCove opens. Does nothing while another copy is at work.
    fn settle_installs(&self, news: &dyn Fn(News)) {
        if !self.has_installs() {
            return;
        }
        // There is nothing to cancel here.
        let never = AtomicBool::new(false);
        let words = |step| (pages::step_in_words(step), String::new());
        let teller = Teller::new(news, &never, self.pause, &words);
        let text: Vec<String> = match self.installs().settle(&teller) {
            Ok(all) => all.iter().filter_map(pages::settled_in_words).collect(),
            Err(e) => vec![pages::whole(&e.to_string())],
        };
        news(News::Busy(None));
        if !text.is_empty() {
            let (title, text) = ("An unfinished install".into(), text.join("\n"));
            news(News::Note { title, text, ending: Ending::Quietly });
        }
    }

    /// Everything about installs. Answers in every case, because a page may be waiting for it. Panics over a damaged
    /// installer never get here: the engine makes errors of them.
    fn look_after_installs(&mut self, ask: InstallsAsk, news: &dyn Fn(News)) {
        let say = |what: InstallsNews| news(News::Installs(Box::new(what)));
        let stop = self.stop.clone();
        let answer = match ask {
            InstallsAsk::Outlook(order) => {
                let outlook = self.installs().outlook(&order).map_err(|e| e.to_string());
                return say(InstallsNews::Outlook(order, outlook));
            }
            InstallsAsk::Fits(together) => {
                let fits = installs::fits(&together.game, &together.addons, &together.wants);
                return say(InstallsNews::Fits(together, fits));
            }
            InstallsAsk::Unsettled => return say(InstallsNews::Unsettled(self.unsettled())),
            InstallsAsk::Install(order) => {
                let words = |step| (pages::heading(&order), pages::step_in_words(step));
                let teller = Teller::new(news, &stop, self.pause, &words);
                match self.installs().install(&order, &teller) {
                    // The window ticks the game first, and then asks for the end.
                    Ok(done) => return say(InstallsNews::Installed(Finished::new(done, &order))),
                    Err(e) if teller.was_stopped.get() => return say(InstallsNews::cancelled(&e.to_string())),
                    Err(e) => InstallsNews::failed(&e.to_string()),
                }
            }
            InstallsAsk::End(finished) => InstallsNews::End(finished),
            InstallsAsk::Decide(id, decision) => {
                let words = |step| (pages::step_in_words(step), String::new());
                let teller = Teller::new(news, &stop, self.pause, &words);
                let done = self.installs().decide(&id, decision, &teller);
                done.map_or_else(|e| InstallsNews::failed(&e.to_string()), |()| InstallsNews::decided(decision))
            }
        };
        // First the list as it is now, so that the page behind the answer does not show what is over.
        let shown = self.rescan(news).and_then(|()| self.view());
        let shown = shown.map(|view| news(News::View(Box::new(view))));
        say(InstallsNews::Unsettled(self.unsettled()));
        say(answer);
        if let Err(e) = shown {
            let (title, text) = ("That did not work".into(), e.to_string());
            // The answer had its own sound.
            news(News::Note { title, text, ending: Ending::Quietly });
        }
    }

    /// Empty while another copy is at work, because what it does would look like something interrupted. If the records
    /// cannot be read, the user was told so when MachineCove opened.
    fn unsettled(&self) -> Vec<Unsettled> {
        let installs = self.installs();
        if !self.has_installs() || installs.is_busy() {
            return Vec::new();
        }
        installs.look().unwrap_or_default()
    }

    fn run(&mut self, errand: &Errand, news: &dyn Fn(News)) -> Result<()> {
        let say = |text: &str| news(News::Busy(Some(text.into())));
        let (gaming, pictures) = self.with_cove(|core, cove| {
            let state = cove.control.state()?;
            let mut only_pictures = None;
            if let Errand::Apply(_) = errand {
                // Here, where progress can be shown. The files are safe to add while Steam runs.
                let plan = cove.preview(&core.scans, &core.settings.options())?;
                let games = cove.wanting(&plan);
                let mut count = 0;
                if !games.is_empty() {
                    say("Finding pictures");
                    count = cove.illustrate(&plan, &|_, _| {})?;
                }
                if plan.changes.is_empty() {
                    // That there is nothing to do is only an answer.
                    let ending = if count > 0 { Ending::Well } else { Ending::Quietly };
                    only_pictures = Some((errand::pictures(count, count > 0 && cove.show(&games)), ending));
                }
            }
            Ok((state.mode == Mode::Gaming, only_pictures))
        })?;
        if let Some((text, ending)) = pictures {
            news(News::Busy(None));
            news(News::View(Box::new(self.view()?)));
            news(News::Note { title: "Done".into(), text, ending });
            return Ok(());
        }
        if gaming || here::started_by_steam() {
            // Leaving Gaming Mode too soon after it started looks like a crash to SteamOS.
            while let rest @ 1.. = errand::rest()?.as_secs() {
                say(&format!("Steam has just started. Going on in {rest} seconds"));
                std::thread::sleep(Duration::from_secs(1));
            }
            say(if gaming { "Going to Desktop Mode" } else { "Closing" });
            errand::send(errand)?;
            news(News::Leave);
            return Ok(());
        }
        let text = self.with_cove(|core, cove| errand::perform(cove, &core.settings, errand, &mut |step| say(step)))?;
        news(News::Busy(None));
        news(News::View(Box::new(self.view()?)));
        news(News::Note { title: "Done".into(), text, ending: Ending::Well });
        Ok(())
    }
}

/// The backup in this file, as it is now.
fn pick(saves: &Saves, game: &Subject, file: &Path) -> Result<Backup> {
    let all = saves.backups(game.app_id)?.all;
    all.into_iter().find(|b| b.file == file).ok_or_else(|| Error::at(file, "this backup is not there any more"))
}

fn folder_of(file: &Path) -> std::path::Display<'_> {
    file.parent().unwrap_or(file).display()
}

/// The download of the list, which the user can leave at any time. It then ends by itself, and nobody hears of it.
struct Leavable<'a>(&'a Teller<'a, Step>);

impl Download for Leavable<'_> {
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let (send, receive) = channel();
        let url = url.to_string();
        std::thread::spawn(move || send.send(machinecove_engine::saves::list::web().get(&url, limit)));
        loop {
            (self.0.news)(News::Step(Wait { can_stop: true, .."Getting the list".into() }));
            match receive.recv_timeout(Duration::from_millis(200)) {
                Ok(done) => return done,
                Err(RecvTimeoutError::Timeout) if self.0.stop.load(Ordering::Relaxed) => {
                    self.0.was_stopped.set(true);
                    return Err(Error::new("Cancelled"));
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return Err(Error::new("the download stopped")),
            }
        }
    }
}

fn here_this_once(ask: SavesAsk) -> SavesAsk {
    match ask {
        SavesAsk::BackUp { key, places, .. } => SavesAsk::BackUp { key, places, here: true },
        SavesAsk::Restore { key, file, agreed, seen, .. } => SavesAsk::Restore { key, file, agreed, seen, here: true },
        other => other,
    }
}

fn update(news: &dyn Fn(News)) -> Result<()> {
    news(News::Busy(Some("Looking for a new version".into())));
    if here::installed()?.kind == here::Kind::Flatpak {
        let updated = here::update_flatpak()?;
        news(News::Busy(None));
        let (title, text, ending) = if updated {
            ("Updated", "Close MachineCove and open it again to use the new version.".to_string(), Ending::Well)
        } else {
            ("Up to date", format!("MachineCove {} is the newest version.", here::VERSION), Ending::Quietly)
        };
        news(News::Note { title: title.into(), text, ending });
        return Ok(());
    }
    let (title, text, ending) = here::with_updater(&Web::patient(), |updater| {
        let Some(release) = updater.check()? else {
            let text = format!("MachineCove {} is the newest version.", here::VERSION);
            return Ok(("Up to date".into(), text, Ending::Quietly));
        };
        news(News::Busy(Some(format!("Downloading version {}", release.version))));
        updater.install(&release)?;
        let text = "Close MachineCove and open it again to use it.".to_string();
        Ok((format!("Updated to {}", release.version), text, Ending::Well))
    })?;
    news(News::Busy(None));
    news(News::Note { title, text, ending });
    Ok(())
}

/// Whether something in the folders is still on its way, so that it is worth looking again without being asked.
fn will_change(scans: &[ScanResult]) -> bool {
    let mut games = scans.iter().flat_map(|s| &s.games);
    games.any(|g| matches!(g.detection.verdict, Verdict::StillCopying(_) | Verdict::Installing))
}

fn entries(
    plan: &Plan,
    shortcuts: &[machinecove_core::shortcuts::Shortcut],
    steam: &Steam,
    tools: &[Tool],
    settings: &Settings,
) -> Vec<Entry> {
    let in_steam = |id| {
        let file = art::in_steam(steam, plan.user, id, Kind::Cover)?;
        let written = file.metadata().and_then(|m| m.modified()).ok();
        Some(Source::File(file, written))
    };
    let mut ids = BTreeSet::new();
    let mut all: Vec<Entry> = plan
        .games
        .iter()
        .map(|g| {
            let file = g.exe.as_ref().map(|e| name(e)).unwrap_or_default();
            let tool = tool_name(tools, &g.tool);
            let id = match g.status {
                Status::InSteam(id) | Status::ByHand(id) => Some(id),
                _ => None,
            };
            ids.extend(id);
            let (state, about) = match &g.status {
                Status::New => (State::Waiting, format!("Starts {file} with {tool}")),
                Status::Unsure(why) => (State::Waiting, format!("Check this one: {why}")),
                Status::LeftOut => (State::Declined, "You left this one out".into()),
                Status::Removed => (State::Declined, "You removed this one in Steam".into()),
                Status::NotReady(why) => (State::NotReady, why.clone()),
                Status::InSteam(_) if !g.included => (State::Managed, "Will be taken out of Steam".into()),
                // It stays in Steam, but it may not start.
                Status::InSteam(_) if matches!(&g.install, Some(i) if matches!(i.what, Case::Interrupted { .. })) => {
                    (State::Managed, "Installing was interrupted".into())
                }
                Status::InSteam(_) => (State::Managed, format!("Starts {file} with {tool}")),
                Status::ByHand(_) => (State::Theirs, "You added this one to Steam yourself".into()),
                Status::Installer(offer) => (State::Installer, offer.to_string()),
            };
            let offer = if let Status::Installer(offer) = &g.status { Some(offer.clone()) } else { None };
            let look = settings.choices.get(&g.place).map(|c| c.look.clone()).unwrap_or_default();
            // Nothing is looked up online for a game that is not even there.
            let later = || match offer {
                Some(_) => Source::None,
                None => Source::Game { title: g.title.clone(), look: look.clone() },
            };
            Entry {
                key: g.place.to_string_lossy().into_owned(),
                title: g.title.clone(),
                about,
                source: id.and_then(in_steam).unwrap_or_else(later),
                state,
                ticked: g.included,
                game: offer.is_none().then(|| Game {
                    place: g.place.clone(),
                    exe: g.exe.clone(),
                    programs: g.programs.clone(),
                    tool: g.tool.clone(),
                    launch: g.launch.clone(),
                    look,
                    app_id: None,
                    shared_by: Vec::new(),
                }),
                offer,
                install: g.install.clone(),
            }
        })
        .collect();
    all.extend(shortcuts.iter().filter(|s| !ids.contains(&s.app_id)).map(|s| Entry {
        key: format!("steam:{}", s.app_id),
        title: s.name.clone(),
        about: "You added this one to Steam yourself".into(),
        source: in_steam(s.app_id).unwrap_or(Source::None),
        state: State::Theirs,
        ticked: true,
        game: None,
        offer: None,
        install: None,
    }));
    all.sort_by_key(|e| (e.state as u8, e.title.to_lowercase()));
    all
}

/// Adds what MachineCove's own list knows about the games.
fn add_numbers(entries: &mut [Entry], library: &Library, users: &[(u32, String)]) {
    for entry in entries.iter_mut().filter(|e| e.state != State::Theirs) {
        let Some(game) = &mut entry.game else { continue };
        let Some(known) = library.games.iter().find(|g| g.place == game.place) else { continue };
        game.app_id = Some(known.app_id);
        let name = |id: &u32| users.iter().find(|(user, _)| user == id).map(|(_, name)| name.clone());
        game.shared_by = known.written.keys().filter_map(name).collect();
    }
}

pub fn name(path: &Path) -> String {
    path.file_name().unwrap_or(path.as_os_str()).to_string_lossy().into_owned()
}

pub fn tool_name(tools: &[Tool], name: &str) -> String {
    tools.iter().find(|t| t.name == name).map_or(name, |t| &t.display_name).to_string()
}

/// As much of a long line as fits in a list.
pub fn start_of(line: &str) -> String {
    let start: String = line.chars().take(90).collect();
    if start.len() < line.len() { format!("{start}…") } else { start }
}

fn in_words(changes: &[Change], tools: &[Tool]) -> Vec<String> {
    let mut lines = Vec::new();
    let mut icons = 0;
    for change in changes {
        lines.push(match change {
            Change::Add { title, launch_options, .. } if !launch_options.is_empty() => {
                format!("Add {title} with these options: {}", start_of(launch_options))
            }
            Change::Add { title, .. } => format!("Add {title}"),
            Change::Update { title, field: Field::Name, to, .. } => format!("Rename {title} to {to}"),
            // This comes along with a change of program.
            Change::Update { field: Field::StartDir, .. } => continue,
            // After an update to a version with icons, this is every game at once.
            Change::Update { field: Field::Icon, .. } => {
                icons += 1;
                continue;
            }
            Change::Update { title, field: Field::Exe, to, .. } => {
                format!("Start {title} with {}", name(Path::new(to.trim_matches('"'))))
            }
            Change::Update { title, field: Field::LaunchOptions, to, .. } if to.is_empty() => {
                format!("Start {title} without launch options")
            }
            Change::Update { title, field: Field::LaunchOptions, to, .. } => {
                format!("Start {title} with these options: {}", start_of(to))
            }
            Change::TakeOver { title, .. } => format!("Manage {title}"),
            Change::SetTool { title, to, .. } => format!("Use {} for {title}", tool_name(tools, to)),
            Change::Remove { title, .. } => format!("Take {title} out of Steam"),
        });
    }
    match icons {
        0 => {}
        1 => lines.push("Give 1 game an icon".into()),
        n => lines.push(format!("Give {n} games an icon")),
    }
    lines
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use machinecove_engine::installs::read::Refusal;
    use machinecove_engine::plan::{Options, plan};
    use machinecove_testkit::setup::FakeSetup;
    use machinecove_testkit::{FakeExe, FakeSteam, RECENT_USER, write};

    #[test]
    fn an_installer_is_a_tile_that_cannot_be_ticked_and_asks_nobody_for_a_cover() {
        let dir = tempfile::tempdir().unwrap();
        let games = dir.path().join("Games");
        std::fs::create_dir(&games).unwrap();
        let exe = FakeSetup::gog("1", "Dark Cave").file("a", b"a").write(&games, "setup_cave").unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let steam = Steam::open(&fake.root).unwrap();
        let options = ScanOptions { settle: Duration::ZERO, ..ScanOptions::usual(dir.path()) };
        let plan =
            plan(&steam, RECENT_USER, &Library::default(), &scan(&[games], &options), &Options::default()).unwrap();
        let entries = entries(&plan, &[], &steam, &[], &Settings::default());
        let [entry] = &entries[..] else { panic!("{entries:#?}") };
        assert_eq!((entry.key.as_str(), entry.title.as_str()), (exe.to_str().unwrap(), "Dark Cave"));
        assert_eq!(entry.about, "Ready to install, version 1.0");
        assert_eq!(entry.state, State::Installer);
        assert!(entry.state.is_above() && !entry.state.can_tick() && !entry.ticked);
        assert_eq!(entry.source, Source::None);
        // It is no game, so nothing about one can be changed.
        assert_eq!(entry.game, None);
        assert!(matches!(entry.offer.as_deref(), Some(Offer::Ready { setup, .. }) if setup.exe == exe));
        assert!(!entry.is_dim());
        let refused = Offer::No(Refusal::RarParts);
        assert!(Entry { offer: Some(Box::new(refused)), ..entry.clone() }.is_dim());
    }

    /// The only record of an install, for a game in `place` that lost a file.
    fn note_interrupted(data: &Path, place: &Path) {
        let id = "0123456789abcdef0123456789abcdef";
        let (root, name) = (place.parent().unwrap().display(), name(place));
        let file = format!(r#"{{ "path": "gone.dat", "size": 5, "sha256": "{}" }}"#, "0".repeat(64));
        let record = format!(
            r#"{{ "format": 1, "id": "{id}", "number": 1, "state": "placing", "root": "{root}", "name": "{name}",
                "title": "{name}", "language": "en-US", "products": [], "files": [{file}], "installers": [] }}"#
        );
        write(data.join(format!("installs/{id}.json")), record).unwrap();
    }

    #[test]
    fn an_interrupted_install_says_so_above_and_below_the_waterline() {
        let dir = tempfile::tempdir().unwrap();
        let (games, data) = (dir.path().join("Games"), dir.path().join("data"));
        let place = games.join("Dark Cave");
        write(place.join("play.exe"), FakeExe::gui().product("Dark Cave").build()).unwrap();
        let fake = FakeSteam::create(&dir.path().join("Steam")).unwrap();
        let steam = Steam::open(&fake.root).unwrap();
        let look =
            || scan(std::slice::from_ref(&games), &ScanOptions { settle: Duration::ZERO, ..ScanOptions::usual(&data) });
        let planned = |library: &Library| plan(&steam, RECENT_USER, library, &look(), &Options::default()).unwrap();
        let added = planned(&Library::default());
        note_interrupted(&data, &place);

        let tile = |library: &Library| entries(&planned(library), &[], &steam, &[], &Settings::default()).remove(0);
        let above = tile(&Library::default());
        assert_eq!(
            (above.about.as_str(), above.state, above.ticked),
            ("Installing was interrupted", State::NotReady, false)
        );
        assert!(matches!(&above.install, Some(one) if matches!(one.what, Case::Interrupted { .. })));
        std::fs::write(fake.shortcuts(RECENT_USER), &added.shortcuts.after).unwrap();
        let below = tile(&added.library);
        assert_eq!(
            (below.about.as_str(), below.state, below.ticked),
            ("Installing was interrupted", State::Managed, true)
        );

        // Only what happens in another window ends by itself.
        assert!(!will_change(&look()));
        let lock = std::fs::File::create(data.join("installs.lock")).unwrap();
        lock.try_lock().unwrap();
        assert!(will_change(&look()));
    }

    /// A large install asks thousands of times each second.
    #[test]
    fn progress_does_not_flood_the_window_and_its_end_is_always_told() {
        let (told, stop) = (std::cell::RefCell::new(Vec::new()), AtomicBool::new(false));
        let news = |news| {
            let News::Step(step) = news else { panic!("{news:?}") };
            told.borrow_mut().push(step.text);
        };
        let words = |step| (String::new(), format!("{step:?}"));
        let teller = Teller::new(&news, &stop, Duration::from_secs(3600), &words);
        const ALL: u64 = 100_000;
        for done in 0..=ALL {
            installs::Watch::step(&teller, installs::Step::Unpacking { done, all: ALL, file: 1, files: 1 }).unwrap();
        }
        // Empty files at the end add no bytes.
        installs::Watch::step(&teller, installs::Step::Unpacking { done: ALL, all: ALL, file: 1, files: 1 }).unwrap();
        installs::Watch::step(&teller, installs::Step::Writing).unwrap();
        let told = told.take();
        assert_eq!(told.len(), 3, "{told:?}");
        assert!(told[0].contains("done: 0") && told[1].contains("done: 100000") && told[2] == "Writing", "{told:?}");
    }

    #[test]
    fn cancel_is_heard_only_where_the_work_can_stop() {
        let stop = AtomicBool::new(true);
        let (news, words) = (|_| (), |step| (format!("{step:?}"), String::new()));
        let teller = Teller::new(&news, &stop, Duration::ZERO, &words);
        assert!(installs::Watch::step(&teller, installs::Step::Placing).is_ok() && !teller.was_stopped.get());
        assert!(installs::Watch::step(&teller, installs::Step::Writing).is_err() && teller.was_stopped.get());
        assert!(installs::Watch::step(&teller, installs::Step::CleaningUp).is_ok());
        let words = |step| (format!("{step:?}"), String::new());
        let teller = Teller::new(&news, &stop, Duration::ZERO, &words);
        assert!(Watch::step(&teller, Step::Swapping).is_ok() && Watch::step(&teller, Step::Looking).is_err());
    }
}
