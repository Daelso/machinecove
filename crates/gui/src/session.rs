//! Everything that takes time or touches files, on a thread of its own. The window sends an [`Ask`] and
//! hears [`News`].

use crate::covers::Source;
use machinecove_core::detect::Verdict;
use machinecove_core::shortcuts::{Field, Shortcuts};
use machinecove_engine::album::Album;
use machinecove_engine::apply;
use machinecove_engine::art::{self, Kind, Look, Match, Pick, picked};
use machinecove_engine::control::{LinuxSteam, Mode};
use machinecove_engine::cove::{self, Cove, Dressed};
use machinecove_engine::errand::{self, Errand};
use machinecove_engine::here;
use machinecove_engine::key::{self, Adopted, Keyring};
use machinecove_engine::library::Library;
use machinecove_engine::plan::{Change, Launch, Plan, Status};
use machinecove_engine::scan::{ScanOptions, ScanResult, scan};
use machinecove_engine::settings::Settings;
use machinecove_engine::steam::{Steam, Tool};
use machinecove_engine::web::{Download, Lookups, Trouble, Web};
use machinecove_engine::{Error, Result};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::Duration;

/// While a game is still being copied, its folder is looked at this often.
const LOOK_AGAIN: Duration = Duration::from_secs(20);

#[derive(Debug, Clone)]
pub enum Ask {
    /// Look through the folders again.
    Scan,
    /// The same, without telling the user.
    LookAgain,
    /// Keep the new choices and work out what they change.
    Choose(Settings),
    Do(Errand),
    Update,
    Install(u32),
    Keyboard,
    /// Give the game in this folder other pictures.
    Dress(PathBuf, Wear),
    /// Take in the key from the user's text file.
    TakeKey,
    ForgetKey,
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

#[derive(Debug, Clone)]
pub enum News {
    View(Box<View>),
    /// The folders are being looked through.
    Looking(bool),
    /// Something the user has to wait for, or nothing.
    Busy(Option<String>),
    Note {
        title: String,
        text: String,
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
    /// `None` for shortcuts that are not MachineCove's business.
    pub game: Option<Game>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Game {
    pub place: PathBuf,
    pub exe: Option<PathBuf>,
    pub programs: Vec<PathBuf>,
    pub tool: String,
    pub launch: Launch,
    pub look: Look,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Could be added.
    Waiting,
    /// Could be added, but the user or Steam said no before.
    Declined,
    NotReady,
    Managed,
    /// In Steam, but added by the user.
    Theirs,
}

impl State {
    pub fn is_above(self) -> bool {
        matches!(self, Self::Waiting | Self::Declined | Self::NotReady)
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
}

pub struct Session {
    send: Sender<Ask>,
    lookups: Lookups,
}

impl Session {
    /// Also gives the settings as they were found. The window must start with these: it saves what it has.
    pub fn start(news: impl Fn(News) + Send + 'static) -> Result<(Self, Settings)> {
        let (send, receive) = channel();
        let data = here::data_folder()?;
        let settings = Settings::load(&here::settings_file(&data))?;
        let (lookups, found) = (Lookups::new(settings.lookups), settings.clone());
        let mut core = Core {
            settings,
            album: Album::new(&data, &here::cache_folder()?, &lookups),
            lookups: lookups.clone(),
            ring: Keyring::new(&data, &here::home()?),
            data,
            steam: None,
            scans: Vec::new(),
        };
        std::thread::spawn(move || {
            if let Some(report) = errand::take_report(&core.data) {
                let title = if report.worked { "Done" } else { "That did not work" };
                news(News::Note { title: title.into(), text: report.text });
            }
            loop {
                let ask = match receive.recv_timeout(LOOK_AGAIN) {
                    Ok(ask) => ask,
                    Err(RecvTimeoutError::Timeout) if core.is_copying() => Ask::LookAgain,
                    Err(RecvTimeoutError::Timeout) => continue,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                if let Err(e) = core.answer(ask, &news) {
                    news(News::Busy(None));
                    news(News::Note { title: "That did not work".into(), text: e.to_string() });
                }
            }
        });
        Ok((Self { send, lookups }, found))
    }

    /// The switch that all parts of the window share.
    pub fn lookups(&self) -> &Lookups {
        &self.lookups
    }

    pub fn ask(&self, ask: Ask) {
        // At once, and not after whatever the worker is busy with.
        if let Ask::Choose(settings) = &ask {
            self.lookups.turn(settings.lookups);
        }
        let _ = self.send.send(ask);
    }
}

struct Core {
    data: PathBuf,
    settings: Settings,
    album: Album,
    lookups: Lookups,
    ring: Keyring,
    steam: Option<Steam>,
    scans: Vec<ScanResult>,
}

impl Core {
    fn answer(&mut self, ask: Ask, news: &dyn Fn(News)) -> Result<()> {
        match ask {
            Ask::Scan => self.rescan(news)?,
            Ask::LookAgain => self.scans = scan(&self.settings.folders, &ScanOptions::default()),
            Ask::Choose(settings) => {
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
                news(News::Key { has_key: false, title: "The key is gone".into(), text });
                return Ok(());
            }
            Ask::Keyboard => return here::open_in_steam("steam://open/keyboard"),
        }
        news(News::View(Box::new(self.view()?)));
        Ok(())
    }

    fn rescan(&mut self, news: &dyn Fn(News)) -> Result<()> {
        news(News::Looking(true));
        self.scans = scan(&self.settings.folders, &ScanOptions::default());
        news(News::Looking(false));
        Ok(())
    }

    fn is_copying(&self) -> bool {
        let mut games = self.scans.iter().flat_map(|s| &s.games);
        games.any(|g| matches!(g.detection.verdict, Verdict::StillCopying(_)))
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
            Ok(View {
                settings: core.settings.clone(),
                entries: entries(&plan, &shortcuts, cove.steam, &tools, &core.settings),
                users: cove.steam.users()?.into_iter().map(|u| (u.id, u.name)).collect(),
                user: cove.user,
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
            let text = "Turn on \"Look for pictures online\" in the menu first. The key is tried there.".into();
            news(News::Key { has_key: self.ring.key().is_some(), title: "Looking online is off".into(), text });
            return;
        }
        news(News::Busy(Some("Trying the key".into())));
        let result = self.ring.adopt(&Web::brief(&self.lookups));
        news(News::Busy(None));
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
        news(News::Key { has_key: self.ring.key().is_some(), title: title.into(), text });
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
                    only_pictures = Some(errand::pictures(count, count > 0 && cove.show(&games)));
                }
            }
            Ok((state.mode == Mode::Gaming, only_pictures))
        })?;
        if let Some(text) = pictures {
            news(News::Busy(None));
            news(News::View(Box::new(self.view()?)));
            news(News::Note { title: "Done".into(), text });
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
        news(News::Note { title: "Done".into(), text });
        Ok(())
    }
}

fn update(news: &dyn Fn(News)) -> Result<()> {
    news(News::Busy(Some("Looking for a new version".into())));
    if here::installed()?.kind == here::Kind::Flatpak {
        let updated = here::update_flatpak()?;
        news(News::Busy(None));
        let (title, text) = if updated {
            ("Updated", "Close MachineCove and open it again to use the new version.".to_string())
        } else {
            ("Up to date", format!("MachineCove {} is the newest version.", here::VERSION))
        };
        news(News::Note { title: title.into(), text });
        return Ok(());
    }
    let (title, text) = here::with_updater(&Web::patient(), |updater| {
        let Some(release) = updater.check()? else {
            return Ok(("Up to date".into(), format!("MachineCove {} is the newest version.", here::VERSION)));
        };
        news(News::Busy(Some(format!("Downloading version {}", release.version))));
        updater.install(&release)?;
        Ok((format!("Updated to {}", release.version), "Close MachineCove and open it again to use it.".to_string()))
    })?;
    news(News::Busy(None));
    news(News::Note { title, text });
    Ok(())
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
                Status::InSteam(_) => (State::Managed, format!("Starts {file} with {tool}")),
                Status::ByHand(_) => (State::Theirs, "You added this one to Steam yourself".into()),
            };
            let look = settings.choices.get(&g.place).map(|c| c.look.clone()).unwrap_or_default();
            let later = || Source::Game { title: g.title.clone(), look: look.clone() };
            Entry {
                key: g.place.to_string_lossy().into_owned(),
                title: g.title.clone(),
                about,
                source: id.and_then(in_steam).unwrap_or_else(later),
                state,
                ticked: g.included,
                game: Some(Game {
                    place: g.place.clone(),
                    exe: g.exe.clone(),
                    programs: g.programs.clone(),
                    tool: g.tool.clone(),
                    launch: g.launch.clone(),
                    look,
                }),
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
    }));
    all.sort_by_key(|e| (e.state as u8, e.title.to_lowercase()));
    all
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
