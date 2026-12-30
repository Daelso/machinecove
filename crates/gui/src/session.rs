//! Everything that takes time or touches files, on a thread of its own. The window sends an [`Ask`] and
//! hears [`News`].

use crate::covers::Source;
use machinecove_core::detect::Verdict;
use machinecove_core::shortcuts::{Field, Shortcuts};
use machinecove_engine::album::Album;
use machinecove_engine::apply;
use machinecove_engine::art::{self, Kind};
use machinecove_engine::control::{LinuxSteam, Mode};
use machinecove_engine::cove::{self, Cove};
use machinecove_engine::errand::{self, Errand};
use machinecove_engine::here;
use machinecove_engine::library::Library;
use machinecove_engine::plan::{Change, Plan, Status};
use machinecove_engine::scan::{ScanOptions, ScanResult, scan};
use machinecove_engine::settings::Settings;
use machinecove_engine::steam::{Steam, Tool};
use machinecove_engine::web::Web;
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
    /// Games in Steam without a cover.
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
}

pub struct Session {
    send: Sender<Ask>,
}

impl Session {
    pub fn start(news: impl Fn(News) + Send + 'static) -> Result<Self> {
        let (send, receive) = channel();
        let data = here::data_folder()?;
        let mut core = Core {
            settings: Settings::load(&here::settings_file(&data))?,
            album: Album::new(&data, &here::cache_folder()?),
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
        Ok(Self { send })
    }

    pub fn ask(&self, ask: Ask) {
        let _ = self.send.send(ask);
    }
}

struct Core {
    data: PathBuf,
    settings: Settings,
    album: Album,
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
            Ask::Install(id) => return open_in_steam(&format!("steam://install/{id}")),
            Ask::Keyboard => return open_in_steam("steam://open/keyboard"),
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
        let (album, web) = (self.album.clone(), Web::brief());
        f(self, &Cove { steam: &steam, user, data: &self.data, album: &album, web: &web, control: &control })
    }

    fn view(&mut self) -> Result<View> {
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
                entries: entries(&plan, &shortcuts, cove.steam, &tools),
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
                own_entry: shortcuts.iter().any(|s| s.exe == program),
            })
        })
    }

    fn run(&mut self, errand: &Errand, news: &dyn Fn(News)) -> Result<()> {
        let say = |text: &str| news(News::Busy(Some(text.into())));
        let (gaming, wait_for_pictures) = self.with_cove(|core, cove| {
            let state = cove.control.state()?;
            let mut only_pictures = false;
            if let Errand::Apply(_) = errand {
                // Here, where progress can be shown. The files are safe to add while Steam runs.
                let plan = cove.preview(&core.scans, &core.settings.options())?;
                if !cove.wanting(&plan).is_empty() {
                    say("Finding covers");
                    cove.illustrate(&plan, &|_, _| {})?;
                }
                only_pictures = plan.changes.is_empty();
            }
            Ok((state.mode == Mode::Gaming, only_pictures))
        })?;
        if wait_for_pictures {
            news(News::Busy(None));
            news(News::View(Box::new(self.view()?)));
            news(News::Note {
                title: "Covers added".into(),
                text: "Steam shows new covers after its next start.".into(),
            });
            return Ok(());
        }
        if gaming || here::started_by_steam() {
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

fn open_in_steam(address: &str) -> Result<()> {
    std::process::Command::new("steam")
        .arg(address)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map(drop)
        .map_err(|e| Error::new(format!("Steam could not be asked: {e}")))
}

fn entries(
    plan: &Plan,
    shortcuts: &[machinecove_core::shortcuts::Shortcut],
    steam: &Steam,
    tools: &[Tool],
) -> Vec<Entry> {
    let in_steam = |id| art::in_steam(steam, plan.user, id, Kind::Cover);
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
            Entry {
                key: g.place.to_string_lossy().into_owned(),
                title: g.title.clone(),
                about,
                source: id.and_then(in_steam).map_or_else(|| Source::Store(g.title.clone()), Source::File),
                state,
                ticked: g.included,
                game: Some(Game {
                    place: g.place.clone(),
                    exe: g.exe.clone(),
                    programs: g.programs.clone(),
                    tool: g.tool.clone(),
                }),
            }
        })
        .collect();
    all.extend(shortcuts.iter().filter(|s| !ids.contains(&s.app_id)).map(|s| Entry {
        key: format!("steam:{}", s.app_id),
        title: s.name.clone(),
        about: "You added this one to Steam yourself".into(),
        source: in_steam(s.app_id).map_or(Source::None, Source::File),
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

fn in_words(changes: &[Change], tools: &[Tool]) -> Vec<String> {
    let mut lines = Vec::new();
    for change in changes {
        lines.push(match change {
            Change::Add { title, .. } => format!("Add {title}"),
            Change::Update { title, field: Field::Name, to, .. } => format!("Rename {title} to {to}"),
            // This comes along with a change of program.
            Change::Update { field: Field::StartDir, .. } => continue,
            Change::Update { title, field: Field::Exe, to, .. } => {
                format!("Start {title} with {}", name(Path::new(to.trim_matches('"'))))
            }
            Change::Update { title, .. } => format!("Change {title}"),
            Change::TakeOver { title, .. } => format!("Manage {title}"),
            Change::SetTool { title, to, .. } => format!("Use {} for {title}", tool_name(tools, to)),
            Change::Remove { title, .. } => format!("Take {title} out of Steam"),
        });
    }
    lines
}
