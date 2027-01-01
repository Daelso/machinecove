//! Works out exactly what an apply would change, without changing anything.
//!
//! A dry run prints a [`Plan`]; a real apply writes the same plan. Neither decides anything itself.

use crate::art::{self, Look};
use crate::installs::Unsettled;
use crate::installs::read::Refusal;
use crate::library::{Game, GogStart, Library, Written};
use crate::offer::Offer;
use crate::scan::{Found, ScanResult, must_wait};
use crate::steam::{Steam, Tool, read_or_empty, resolve_tool};
use crate::{Error, Result};
use machinecove_core::appid;
use machinecove_core::compat;
use machinecove_core::detect::Verdict;
use machinecove_core::names::{is_unsafe_to_show, shown};
use machinecove_core::shortcuts::{Field, NewShortcut, Shortcut, Shortcuts};
use machinecove_core::title::same_game;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum TakeOver {
    /// Leave shortcuts the user made alone.
    #[default]
    None,
    All,
    Only(Vec<u32>),
}

#[derive(Debug, Clone)]
pub struct Options {
    /// The Proton version for games without their own choice, by name, alias or display name.
    pub tool: String,
    pub take_over: TakeOver,
    pub include_uncertain: bool,
    /// Remove games whose folder is gone.
    pub remove_missing: bool,
    /// Add games again that the user deleted in Steam.
    pub add_back: bool,
    /// Titles or folder names to leave out this time.
    pub exclude: Vec<String>,
    /// The user's own choices, by the game's folder.
    pub choices: BTreeMap<PathBuf, Choice>,
}

/// What the user decided about one game. Anything not chosen is worked out.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice {
    pub title: Option<String>,
    pub exe: Option<PathBuf>,
    pub tool: Option<String>,
    /// Steam's launch options. Empty means none.
    pub launch: Option<String>,
    /// Add it even if it is uncertain, was removed in Steam or was added by hand; or never add it.
    pub include: Option<bool>,
    pub look: Look,
}

/// Where a game stands, for the user to see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    New,
    /// The program is only a guess, for this reason.
    Unsure(String),
    LeftOut,
    /// The user took it out of Steam.
    Removed,
    /// The user added it to Steam without MachineCove.
    ByHand(u32),
    InSteam(u32),
    /// It cannot be added, for this reason.
    NotReady(String),
    /// Not a game, but an installer. It is never added.
    Installer(Box<Offer>),
}

/// The launch options of a game.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Launch {
    pub line: String,
    /// The user changed them in Steam, so they stay as they are there.
    pub is_theirs: bool,
}

/// One game found in the folders.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub place: PathBuf,
    pub title: String,
    pub exe: Option<PathBuf>,
    pub tool: String,
    pub launch: Launch,
    pub programs: Vec<PathBuf>,
    pub status: Status,
    /// Whether this plan adds it, takes it over or already manages it.
    pub included: bool,
    /// What the user has to decide about how it was installed, if anything.
    pub install: Option<Unsettled>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            tool: "proton_experimental".into(),
            take_over: TakeOver::None,
            include_uncertain: false,
            remove_missing: false,
            add_back: false,
            exclude: Vec::new(),
            choices: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Change {
    /// `old_prefix` means Proton data from an earlier shortcut with this ID exists and will be used.
    Add {
        app_id: u32,
        title: String,
        exe: String,
        start_dir: String,
        launch_options: String,
        tool: String,
        old_prefix: bool,
    },
    Update {
        app_id: u32,
        title: String,
        field: Field,
        from: String,
        to: String,
    },
    /// Start managing a shortcut the user made. The shortcut itself stays as it is.
    TakeOver {
        app_id: u32,
        title: String,
        exe: String,
    },
    SetTool {
        app_id: u32,
        title: String,
        from: Option<String>,
        to: String,
    },
    Remove {
        app_id: u32,
        title: String,
        tool: Option<String>,
    },
}

/// Something the user should know about a game that is not a change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Note {
    pub title: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileChange {
    pub path: PathBuf,
    pub before: Vec<u8>,
    pub after: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct Plan {
    pub user: u32,
    pub changes: Vec<Change>,
    pub notes: Vec<Note>,
    pub games: Vec<Listed>,
    /// Managed games whose folder is gone.
    pub missing: Vec<String>,
    app_ids: BTreeSet<u32>,
    /// What the user chose for pictures, by the game's folder.
    pub(crate) looks: BTreeMap<PathBuf, Look>,
    /// Reasons a real apply must not go ahead yet.
    pub problems: Vec<String>,
    pub shortcuts: FileChange,
    pub config: FileChange,
    pub library: Library,
}

impl Plan {
    /// Whether a shortcut is in Steam once this plan is written.
    pub fn in_steam(&self, app_id: u32) -> bool {
        self.app_ids.contains(&app_id)
    }

    /// Two plans with the same fingerprint make the same changes for the same account.
    pub fn fingerprint(&self) -> String {
        let hash = Sha256::digest(format!("{} {:?}", self.user, self.changes));
        hash.iter().map(|b| format!("{b:02x}")).collect()
    }
}

pub fn plan(steam: &Steam, user: u32, library: &Library, scans: &[ScanResult], options: &Options) -> Result<Plan> {
    let shortcuts_path = steam.shortcuts_path(user);
    let config_path = steam.config_path();
    let shortcuts_before = read_or_empty(&shortcuts_path)?;
    let config_before = read_or_empty(&config_path)?;
    let shortcuts = Shortcuts::parse(&shortcuts_before).map_err(|e| Error::at(&shortcuts_path, e))?;
    let mapping = compat::tools(&config_before).map_err(|e| Error::at(&config_path, e))?;
    let (tools, warning) = steam.tools();
    let default_tool = find_tool(&tools, &options.tool)?.name.clone();

    let mut planner = Planner {
        steam,
        user,
        options,
        tools: &tools,
        default_tool,
        ids_in_use: ids_in_use(steam, library),
        existing: shortcuts.list(),
        mapping,
        shortcuts,
        tool_edits: Vec::new(),
        library: library.clone(),
        changes: Vec::new(),
        notes: Vec::new(),
        games: Vec::new(),
        missing: Vec::new(),
    };
    for scan in scans {
        if let Some(problem) = &scan.problem {
            planner.note(
                &scan.root.display().to_string(),
                format!("could not be read, so its games are left alone ({problem})"),
            );
        }
        for found in &scan.games {
            planner.consider(found)?;
        }
    }
    planner.handle_missing(scans);

    let edits: Vec<(u32, Option<&str>)> = planner.tool_edits.iter().map(|(id, t)| (*id, t.as_deref())).collect();
    let config_after = compat::set_tools(&config_before, &edits).map_err(|e| Error::at(&config_path, e))?;
    let used: BTreeSet<&str> = edits.iter().filter_map(|(_, t)| *t).collect();
    let mut problems: Vec<String> = used
        .iter()
        .filter_map(|name| tools.iter().find(|t| t.name == *name && !t.installed))
        .map(how_to_install)
        .collect();
    problems.extend(warning.filter(|_| !used.is_empty()));

    let mut library = planner.library;
    if !planner.changes.is_empty() {
        library.last_user = Some(user);
    }
    // Without a change to make, hand back the original bytes, even for a file that does not exist.
    let shortcuts_after = if planner.shortcuts.list() == planner.existing {
        shortcuts_before.clone()
    } else {
        planner.shortcuts.to_bytes()
    };
    Ok(Plan {
        user,
        changes: planner.changes,
        notes: planner.notes,
        games: planner.games,
        missing: planner.missing,
        app_ids: planner.shortcuts.list().iter().map(|s| s.app_id).collect(),
        looks: options.choices.iter().map(|(place, c)| (place.clone(), c.look.clone())).collect(),
        problems,
        shortcuts: FileChange { path: shortcuts_path, before: shortcuts_before, after: shortcuts_after },
        config: FileChange { path: config_path, before: config_before, after: config_after },
        library,
    })
}

struct Planner<'a> {
    steam: &'a Steam,
    user: u32,
    options: &'a Options,
    tools: &'a [Tool],
    default_tool: String,
    ids_in_use: BTreeSet<u32>,
    /// The account's shortcuts before any change.
    existing: Vec<Shortcut>,
    mapping: BTreeMap<String, String>,
    shortcuts: Shortcuts,
    tool_edits: Vec<(u32, Option<String>)>,
    library: Library,
    changes: Vec<Change>,
    notes: Vec<Note>,
    games: Vec<Listed>,
    missing: Vec<String>,
}

impl Planner<'_> {
    fn note(&mut self, title: &str, text: impl Into<String>) {
        self.notes.push(Note { title: title.into(), text: text.into() });
    }

    fn list(&mut self, found: &Found, title: &str, status: Status, included: bool) {
        let known = self.known(found).and_then(|at| self.library.games.get(at));
        let exe = known.map(|g| g.program().to_path_buf()).or_else(|| found.exe.clone());
        let choice = self.options.choices.get(&found.place);
        let launch = self.launch(known, found, choice, &status);
        let choice = choice.and_then(|c| c.tool.clone());
        let tool = known.and_then(|g| g.tool_edit.clone()).or(choice).unwrap_or_else(|| self.default_tool.clone());
        let (place, programs) = (found.place.clone(), found.programs.clone());
        let install = found.install.clone();
        self.games.push(Listed { place, title: title.into(), exe, tool, launch, programs, status, included, install });
    }

    /// Something that cannot be added as it is. Nothing happens for what is no game.
    fn list_unusable(&mut self, found: &Found, title: &str) {
        let Some(why) = not_ready(&found.detection.verdict) else { return };
        // If there is something to decide about it, only a game has a page for that.
        let is_installer = found.detection.verdict == Verdict::NeedsInstalling && found.install.is_none();
        let status =
            if is_installer { Status::Installer(Box::new(Offer::No(Refusal::NotGog))) } else { Status::NotReady(why) };
        self.list(found, title, status, false);
    }

    /// The options a game will have after this plan. Asked before the plan touches its shortcut.
    fn launch(&self, known: Option<&Game>, found: &Found, choice: Option<&Choice>, status: &Status) -> Launch {
        let in_steam = |id| self.shortcuts.find(id).map(|s| s.launch_options);
        let ours = |line| Launch { line, is_theirs: false };
        let chosen = choice.and_then(|c| c.launch.clone());
        let Some(game) = known else {
            let usual = if let Status::ByHand(id) = status { in_steam(*id) } else { arguments_of_gog(found) };
            return ours(chosen.or(usual).unwrap_or_default());
        };
        match (in_steam(game.app_id), game.written.get(&self.user)) {
            (Some(now), Some(written)) if now != written.launch_options => Launch { line: now, is_theirs: true },
            _ => ours(game.options().to_string()),
        }
    }

    /// Lists an installer and nothing more. What was chosen for its path, or is in Steam, does not count: it is not a
    /// game.
    fn list_installer(&mut self, found: &Found, offer: &Offer) {
        let title = &found.title.text;
        if self.is_excluded(found, title) {
            return;
        }
        match &found.detection.verdict {
            copying @ Verdict::StillCopying(_) => self.explain_skip(title, copying),
            _ => self.note(title, offer.to_string()),
        }
        self.games.push(Listed {
            place: found.place.clone(),
            title: title.clone(),
            exe: None,
            tool: self.default_tool.clone(),
            launch: Launch::default(),
            programs: Vec::new(),
            status: Status::Installer(Box::new(offer.clone())),
            included: false,
            install: None,
        });
    }

    fn is_excluded(&mut self, found: &Found, title: &str) -> bool {
        let place = crate::scan::name_of(&found.place);
        let is = self.options.exclude.iter().any(|x| x.eq_ignore_ascii_case(title) || x.eq_ignore_ascii_case(&place));
        if is {
            self.note(title, "left out, as you asked");
        }
        is
    }

    fn consider(&mut self, found: &Found) -> Result<()> {
        if let Some(offer) = &found.installer {
            self.list_installer(found, offer);
            return Ok(());
        }
        let choice = self.options.choices.get(&found.place).cloned().unwrap_or_default();
        let mut found = found.clone();
        if let Some(exe) = choice.exe.as_ref().filter(|e| e.is_file()) {
            found.exe_size = exe.metadata().map_or(0, |m| m.len());
            found.exe = Some(exe.clone());
            if !must_wait(&found.detection.verdict) {
                found.detection.verdict = Verdict::Sure;
            }
        }
        let found = &found;
        let title = choice.title.clone().unwrap_or_else(|| found.title.text.clone());
        if self.is_excluded(found, &title) {
            return Ok(());
        }
        let known = self.known(found).or_else(|| self.moved_from(found));
        if let Some(at) = known {
            if let Some(game) = self.library.games.get_mut(at) {
                game.title_edit = choice.title.or(game.title_edit.take());
                game.exe_edit = choice.exe.filter(|e| e.is_file()).or(game.exe_edit.take());
                game.tool_edit = choice.tool.or(game.tool_edit.take());
                if let Some(line) = choice.launch {
                    game.set_options(line);
                }
            }
            return self.refresh(at, found, choice.include);
        }
        if let Some(shortcut) = self.made_by_hand(found) {
            // Nothing is done with a game that may not be complete, not even what the user chose before.
            let is_unclear = matches!(found.detection.verdict, Verdict::Installing | Verdict::Interrupted);
            let is_chosen = match &self.options.take_over {
                TakeOver::None => false,
                TakeOver::All => true,
                TakeOver::Only(ids) => ids.contains(&shortcut.app_id),
            } || choice.include == Some(true);
            let wanted = is_chosen && !is_unclear;
            self.list(found, &shortcut.name, Status::ByHand(shortcut.app_id), wanted);
            return self.offer_take_over(&shortcut, found, wanted, &choice);
        }
        let Some(exe) = &found.exe else {
            self.explain_skip(&title, &found.detection.verdict);
            self.list_unusable(found, &title);
            return Ok(());
        };
        if choice.include == Some(false) {
            self.note(&title, "left out, as you asked before");
            self.list(found, &title, Status::LeftOut, false);
            return Ok(());
        }
        let target = match self.target(exe, None) {
            Ok(target) => target,
            Err(problem) => {
                self.note(&title, problem.0.clone());
                self.list(found, &title, Status::NotReady(problem.0), false);
                return Ok(());
            }
        };
        let status = match &found.detection.verdict {
            Verdict::Sure => Status::New,
            Verdict::Check(why) => {
                let wanted = self.options.include_uncertain || choice.include == Some(true);
                if !wanted {
                    self.explain_skip(&title, &found.detection.verdict);
                    self.list(found, &title, Status::Unsure(why.clone()), false);
                    return Ok(());
                }
                Status::Unsure(why.clone())
            }
            other => {
                self.explain_skip(&title, other);
                self.list_unusable(found, &title);
                return Ok(());
            }
        };
        let app_id = appid::allocate(&target.exe, &title, |id| self.ids_in_use.contains(&id));
        self.ids_in_use.insert(app_id);
        let mut game = Game {
            app_id,
            place: found.place.clone(),
            exe: exe.clone(),
            exe_size: found.exe_size,
            product: found.product.clone(),
            title: found.title.text.clone(),
            launch_options: String::new(),
            by_gog: found.by_gog.clone(),
            title_edit: choice.title,
            exe_edit: choice.exe.filter(|e| e.is_file()),
            tool_edit: choice.tool,
            excluded: false,
            written: Default::default(),
            tool_written: None,
        };
        if let Some(line) = choice.launch {
            game.set_options(line);
        }
        self.library.games.push(game);
        self.list(found, &title, status, true);
        self.add(self.library.games.len() - 1)
    }

    /// A known game: put it on this account if it is not there yet, and carry over changes.
    fn refresh(&mut self, at: usize, found: &Found, include: Option<bool>) -> Result<()> {
        let Some(game) = self.library.games.get_mut(at) else { return Ok(()) };
        let title = game.title_edit.clone().unwrap_or_else(|| game.title.clone());
        if game.excluded {
            self.note(&title, "left out, as you asked before");
            self.list(found, &title, Status::LeftOut, false);
            return Ok(());
        }
        let game_id = game.app_id;
        if must_wait(&found.detection.verdict) {
            self.explain_skip(&title, &found.detection.verdict);
            let in_steam = self.shortcuts.find(game_id).is_some();
            let why = not_ready(&found.detection.verdict).unwrap_or_default();
            self.list(found, &title, if in_steam { Status::InSteam(game_id) } else { Status::NotReady(why) }, in_steam);
            return Ok(());
        }
        // A wider folder stays the game's place, because places of its saves are relative to it.
        if !found.place.starts_with(&game.place) {
            let old = game.place.clone();
            if let Some(exe) = same_program(game, found) {
                game.exe = exe;
            }
            // The user's own .exe choice moves along with the folder.
            game.exe_edit = game
                .exe_edit
                .as_ref()
                .and_then(|e| e.strip_prefix(&old).ok().map(|inside| found.place.join(inside)))
                .filter(|e| e.is_file());
            game.place = found.place.clone();
            self.note(&title, format!("moved here from {}, so it keeps its saves", old.display()));
        }
        let Some(game) = self.library.games.get_mut(at) else { return Ok(()) };
        // Keep the program that worked before, even if detection would now prefer another one.
        if !game.exe.is_file()
            && let Some(exe) = &found.exe
        {
            game.exe = exe.clone();
            game.exe_size = found.exe_size;
            game.product = found.product.clone();
            // GOG's notes changed with the program. A game that started without them goes on without them.
            if let (Some(old), Some(new)) = (&mut game.by_gog, &found.by_gog) {
                let arguments = old.arguments.as_ref().and(new.arguments.clone());
                *old = GogStart { arguments, ..new.clone() };
            }
        }
        let (app_id, was_added) = (game.app_id, game.written.contains_key(&self.user));
        match self.shortcuts.find(app_id) {
            Some(_) if include == Some(false) => {
                self.list(found, &title, Status::InSteam(app_id), false);
                self.take_out(app_id, title);
                Ok(())
            }
            None if include == Some(false) => {
                self.note(&title, "left out, as you asked before");
                self.list(found, &title, Status::LeftOut, false);
                Ok(())
            }
            Some(current) => {
                self.list(found, &title, Status::InSteam(app_id), true);
                self.update(at, &current)
            }
            None if was_added => {
                let include = include == Some(true) || self.options.add_back;
                self.list(found, &title, Status::Removed, include);
                if include {
                    return self.add(at);
                }
                self.note(&title, "you removed this from Steam, so it stays out");
                Ok(())
            }
            None => {
                self.list(found, &title, Status::New, true);
                self.add(at)
            }
        }
    }

    /// Takes a game off this account. Its entry stays in the library, so it gets the same ID, and with it
    /// the same saves, if it ever comes back.
    fn take_out(&mut self, app_id: u32, title: String) {
        let tool = self.mapping.get(&app_id.to_string()).cloned();
        if self.shortcuts.remove(app_id) {
            self.changes.push(Change::Remove { app_id, title, tool });
        }
        // The Proton choice is shared with other accounts.
        let users = self.library.games.iter().find(|g| g.app_id == app_id).map(|g| g.written.len());
        if users.unwrap_or(0) <= 1 {
            self.tool_edits.push((app_id, None));
        }
    }

    fn add(&mut self, at: usize) -> Result<()> {
        let Some((app_id, title, target, launch_options)) = self.desired(at) else { return Ok(()) };
        let tool = self.tool_for(at)?;
        self.shortcuts.add(&NewShortcut {
            app_id,
            name: title.clone(),
            exe: target.exe.clone(),
            start_dir: target.start_dir.clone(),
            icon: self.icon(app_id),
            launch_options: launch_options.clone(),
        });
        if self.mapping.get(&app_id.to_string()) != Some(&tool) {
            self.tool_edits.push((app_id, Some(tool.clone())));
        }
        self.changes.push(Change::Add {
            app_id,
            title: title.clone(),
            exe: target.exe.clone(),
            start_dir: target.start_dir.clone(),
            launch_options: launch_options.clone(),
            tool: tool.clone(),
            old_prefix: self.steam.has_prefix(app_id),
        });
        let (user, icon) = (self.user, self.icon(app_id));
        if let Some(game) = self.library.games.get_mut(at) {
            game.tool_written = Some(tool);
            let (exe, start_dir) = (target.exe, target.start_dir);
            game.written.insert(user, Written { name: title, exe, start_dir, launch_options, icon });
        }
        Ok(())
    }

    /// What the shortcut says about its icon. The file itself comes with the other pictures.
    fn icon(&self, app_id: u32) -> String {
        art::icon_file(self.steam, self.user, app_id).to_str().unwrap_or_default().to_string()
    }

    /// Updates fields that still hold what MachineCove wrote. Anything else is the user's own edit.
    fn update(&mut self, at: usize, current: &Shortcut) -> Result<()> {
        let Some((app_id, title, target, launch_options)) = self.desired(at) else { return Ok(()) };
        let Some(mut written) = self.library.games.get(at).and_then(|g| g.written.get(&self.user)).cloned() else {
            return Ok(());
        };
        // The same program means the user's own arguments and start folder stay as they are.
        let same_program = unquote(&current.exe) == unquote(&target.exe);
        let (exe, start_dir) = if same_program {
            (current.exe.clone(), current.start_dir.clone())
        } else {
            (format!("{}{}", target.exe, arguments(&current.exe)), target.start_dir)
        };
        let icon = self.icon(app_id);
        for (field, now, last, want) in [
            (Field::Name, &current.name, &mut written.name, &title),
            (Field::Exe, &current.exe, &mut written.exe, &exe),
            (Field::StartDir, &current.start_dir, &mut written.start_dir, &start_dir),
            (Field::LaunchOptions, &current.launch_options, &mut written.launch_options, &launch_options),
            (Field::Icon, &current.icon, &mut written.icon, &icon),
        ] {
            if now == want || now != last {
                continue;
            }
            self.shortcuts.set(app_id, field, want);
            self.changes.push(Change::Update {
                app_id,
                title: title.clone(),
                field,
                from: now.clone(),
                to: want.clone(),
            });
            *last = want.clone();
        }
        let want = self.tool_for(at)?;
        let now = self.mapping.get(&app_id.to_string()).cloned();
        let last = self.library.games.get(at).and_then(|g| g.tool_written.clone());
        if now.as_ref() != Some(&want) && (now.is_none() || now == last) {
            self.tool_edits.push((app_id, Some(want.clone())));
            self.changes.push(Change::SetTool { app_id, title, from: now, to: want.clone() });
            if let Some(game) = self.library.games.get_mut(at) {
                game.tool_written = Some(want);
            }
        }
        if let Some(game) = self.library.games.get_mut(at) {
            game.written.insert(self.user, written);
        }
        Ok(())
    }

    fn offer_take_over(&mut self, shortcut: &Shortcut, found: &Found, wanted: bool, choice: &Choice) -> Result<()> {
        let app_id = shortcut.app_id;
        if !wanted {
            self.note(
                &found.title.text,
                format!("already in Steam as \"{}\" (ID {app_id}), so it was not added again", shortcut.name),
            );
            return Ok(());
        }
        let mut written = BTreeMap::new();
        written.insert(
            self.user,
            Written {
                name: shortcut.name.clone(),
                exe: shortcut.exe.clone(),
                start_dir: shortcut.start_dir.clone(),
                launch_options: shortcut.launch_options.clone(),
                // So that an icon the user chose counts as their edit, and an empty place gets one.
                icon: String::new(),
            },
        );
        let exe = PathBuf::from(unquote(&shortcut.exe));
        self.changes.push(Change::TakeOver { app_id, title: shortcut.name.clone(), exe: shortcut.exe.clone() });
        // Steam names a new shortcut after its file. That is not a name anyone chose.
        let has_default_name = exe.file_name().is_some_and(|f| f.eq_ignore_ascii_case(shortcut.name.as_str()));
        self.library.games.push(Game {
            app_id,
            place: found.place.clone(),
            exe: exe.clone(),
            exe_size: exe.metadata().map_or(0, |m| m.len()),
            product: found.product.clone(),
            title: found.title.text.clone(),
            launch_options: choice.launch.clone().unwrap_or_else(|| shortcut.launch_options.clone()),
            by_gog: None,
            // What the user set up by hand counts as their choice. A Proton version they picked is kept
            // too, because it was not written by MachineCove.
            title_edit: choice.title.clone().or((!has_default_name).then(|| shortcut.name.clone())),
            exe_edit: Some(choice.exe.clone().filter(|e| e.is_file()).unwrap_or(exe)),
            tool_edit: choice.tool.clone(),
            tool_written: None,
            excluded: false,
            written,
        });
        self.update(self.library.games.len() - 1, shortcut)
    }

    fn handle_missing(&mut self, scans: &[ScanResult]) {
        // A folder that cannot be read may be an SD card that is not inserted. That is not "gone".
        let readable: Vec<&Path> = scans.iter().filter(|s| s.problem.is_none()).map(|s| s.root.as_path()).collect();
        let is_gone = |g: &Game| !g.place.exists() && readable.iter().any(|r| g.place.starts_with(r));
        let gone: Vec<Game> = self.library.games.iter().filter(|g| is_gone(g)).cloned().collect();
        for game in gone {
            let title = game.title_edit.clone().unwrap_or_else(|| game.title.clone());
            if !self.options.remove_missing {
                self.note(&title, "its folder is missing; use --remove-missing to take it out of Steam");
                self.missing.push(title);
                continue;
            }
            let tool = self.mapping.get(&game.app_id.to_string()).cloned();
            if self.shortcuts.remove(game.app_id) {
                self.changes.push(Change::Remove { app_id: game.app_id, title, tool });
            }
            if let Some(kept) = self.library.games.iter_mut().find(|g| g.app_id == game.app_id) {
                kept.written.remove(&self.user);
            }
            // Other accounts may still use the game, and the Proton choice is shared.
            if game.written.keys().all(|u| *u == self.user) {
                self.tool_edits.push((game.app_id, None));
                self.library.games.retain(|g| g.app_id != game.app_id);
            }
        }
    }

    /// The game that is in this folder, if MachineCove knows it.
    fn known(&self, found: &Found) -> Option<usize> {
        let games = &self.library.games;
        games.iter().position(|g| g.place == found.place).or_else(|| {
            // Without GOG's notes, several games in one folder may have been added as one.
            let is_wider =
                |g: &Game| found.place.starts_with(&g.place) && found.programs.iter().any(|p| p == g.program());
            games.iter().position(|g| !found.gog.is_empty() && is_wider(g))
        })
    }

    /// A game whose old folder is gone and whose program matches, if there is exactly one.
    fn moved_from(&self, found: &Found) -> Option<usize> {
        let mut matches = self.library.games.iter().enumerate().filter(|(_, g)| {
            !g.place.exists()
                && (g.exe_size == found.exe_size && g.product == found.product || same_program(g, found).is_some())
                && same_game(&crate::scan::name_of(&g.place), &crate::scan::name_of(&found.place))
        });
        let first = matches.next()?.0;
        matches.next().is_none().then_some(first)
    }

    fn made_by_hand(&self, found: &Found) -> Option<Shortcut> {
        let real = |p: &Path| p.canonicalize().ok();
        let programs: Vec<PathBuf> = found.programs.iter().filter_map(|p| real(p)).collect();
        self.existing
            .iter()
            .filter(|s| !self.library.games.iter().any(|g| g.app_id == s.app_id))
            .find(|s| real(Path::new(unquote(&s.exe))).is_some_and(|p| programs.contains(&p)))
            .cloned()
    }

    fn desired(&mut self, at: usize) -> Option<(u32, String, Target, String)> {
        let game = self.library.games.get(at)?;
        let title = game.title_edit.as_ref().unwrap_or(&game.title).clone();
        match self.target(game.program(), game.start_folder()) {
            Ok(target) => Some((game.app_id, title, target, game.options().to_string())),
            Err(problem) => {
                self.note(&title, problem.0);
                None
            }
        }
    }

    /// The paths in Steam's form, or why Steam cannot store them. Without a usable start folder, it is the program's.
    fn target(&self, exe: &Path, start: Option<PathBuf>) -> Result<Target> {
        let (Some(path), Some(folder)) = (exe.to_str(), exe.parent().and_then(Path::to_str)) else {
            return Err(Error::new(
                "its path contains characters that are not valid text; rename the folder to add it",
            ));
        };
        check_path(path)?;
        let start = start.filter(|s| s.is_dir());
        let folder = start.as_ref().and_then(|s| s.to_str()).filter(|s| check_path(s).is_ok()).unwrap_or(folder);
        Ok(Target { exe: format!("\"{path}\""), start_dir: format!("\"{folder}\"") })
    }

    fn tool_for(&self, at: usize) -> Result<String> {
        match self.library.games.get(at).and_then(|g| g.tool_edit.as_ref()) {
            Some(own) => Ok(find_tool(self.tools, own)?.name.clone()),
            None => Ok(self.default_tool.clone()),
        }
    }

    fn explain_skip(&mut self, title: &str, verdict: &Verdict) {
        let text = match verdict {
            Verdict::Sure => return,
            Verdict::Check(why) => format!("not added until you check it: {why}"),
            Verdict::NeedsInstalling => "needs installing, and is not from GOG".into(),
            Verdict::StillCopying(file) => format!("still copying ({file}); scan again when it has finished"),
            Verdict::Installing => "MachineCove is installing it in another window".into(),
            Verdict::Interrupted => "installing was interrupted, so it is left alone until you decide about it".into(),
            Verdict::Skipped(why) => format!("skipped: {why}"),
            Verdict::NoProgram => "no Windows game found here".into(),
        };
        self.note(title, text);
    }
}

/// Why something that looks like a game cannot be added yet. `None` for things that are not games.
fn not_ready(verdict: &Verdict) -> Option<String> {
    match verdict {
        Verdict::NeedsInstalling => Some(Refusal::NotGog.to_string()),
        Verdict::StillCopying(_) => Some(Refusal::Copying.to_string()),
        Verdict::Installing => Some("Installing".into()),
        Verdict::Interrupted => Some("Installing was interrupted".into()),
        _ => None,
    }
}

/// GOG's arguments for a new game, if it starts with GOG's program.
fn arguments_of_gog(found: &Found) -> Option<String> {
    let (gog, exe) = (found.by_gog.as_ref()?, found.exe.as_ref()?);
    if gog.is(&found.place, exe) { gog.arguments.clone() } else { None }
}

/// The game's program in the folder it seems to have moved to. Only asked where GOG names a program, because that may
/// be another one than the game was added with.
fn same_program(game: &Game, found: &Found) -> Option<PathBuf> {
    found.by_gog.as_ref()?;
    let exe = found.place.join(game.exe.strip_prefix(&game.place).ok()?);
    let there = exe.metadata().ok()?;
    (there.is_file() && there.len() == game.exe_size).then_some(exe)
}

struct Target {
    exe: String,
    start_dir: String,
}

fn find_tool<'a>(tools: &'a [Tool], asked: &str) -> Result<&'a Tool> {
    resolve_tool(tools, asked).ok_or_else(|| {
        let names: Vec<&str> = tools.iter().map(|t| t.name.as_str()).collect();
        Error::new(format!("Steam does not know a Proton version called \"{asked}\". It knows: {}", names.join(", ")))
    })
}

fn how_to_install(tool: &Tool) -> String {
    let link = tool.app_id.map(|id| format!(", or open steam://install/{id}")).unwrap_or_default();
    format!(
        "{} is not installed. In Steam, search your library for \"{}\" (with Tools shown) and install it{link}.",
        tool.display_name, tool.display_name
    )
}

/// IDs that a new game must not get. The other accounts matter too, because Proton data is shared.
fn ids_in_use(steam: &Steam, library: &Library) -> BTreeSet<u32> {
    let mut ids: BTreeSet<u32> = library.games.iter().map(|g| g.app_id).collect();
    for user in steam.users().unwrap_or_default() {
        let file = read_or_empty(&steam.shortcuts_path(user.id)).unwrap_or_default();
        ids.extend(Shortcuts::parse(&file).map(|s| s.list()).unwrap_or_default().iter().map(|s| s.app_id));
    }
    ids
}

/// Whatever follows the quoted program in Steam's `Exe` field.
fn arguments(exe: &str) -> &str {
    exe.trim().strip_prefix('"').and_then(|rest| rest.split_once('"')).map_or("", |(_, tail)| tail)
}

/// The program in Steam's `Exe` field, which may carry arguments after the closing quote.
fn unquote(exe: &str) -> &str {
    match exe.trim().strip_prefix('"') {
        Some(rest) => rest.split('"').next().unwrap_or(rest),
        None => exe.trim(),
    }
}

/// Steam starts games through a shell, where some characters keep their meaning even inside quotes.
pub(crate) fn check_path(path: &str) -> Result<()> {
    match path.chars().find(|c| matches!(c, '"' | '$' | '`' | '\\') || is_unsafe_to_show(*c)) {
        None => Ok(()),
        Some(c) => Err(Error::new(format!(
            "its path contains {}, which could be run as a command when Steam starts the game; rename the folder to add it",
            shown(&c.to_string())
        ))),
    }
}
