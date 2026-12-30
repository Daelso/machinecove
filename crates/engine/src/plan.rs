//! Works out exactly what an apply would change, without changing anything.
//!
//! A dry run prints a [`Plan`]; a real apply writes the same plan. Neither decides anything itself.

use crate::library::{Game, Library, Written};
use crate::scan::{Found, ScanResult};
use crate::steam::{Steam, Tool, read_or_empty, resolve_tool};
use crate::{Error, Result};
use machinecove_core::appid;
use machinecove_core::compat;
use machinecove_core::detect::Verdict;
use machinecove_core::names::{is_unsafe_to_show, shown};
use machinecove_core::shortcuts::{Field, NewShortcut, Shortcut, Shortcuts};
use machinecove_core::title::same_game;
use std::collections::BTreeSet;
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
    /// Reasons a real apply must not go ahead yet.
    pub problems: Vec<String>,
    pub shortcuts: FileChange,
    pub config: FileChange,
    pub library: Library,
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
    mapping: std::collections::BTreeMap<String, String>,
    shortcuts: Shortcuts,
    tool_edits: Vec<(u32, Option<String>)>,
    library: Library,
    changes: Vec<Change>,
    notes: Vec<Note>,
}

impl Planner<'_> {
    fn note(&mut self, title: &str, text: impl Into<String>) {
        self.notes.push(Note { title: title.into(), text: text.into() });
    }

    fn consider(&mut self, found: &Found) -> Result<()> {
        let title = found.title.text.clone();
        let place = crate::scan::name_of(&found.place);
        if self.options.exclude.iter().any(|x| x.eq_ignore_ascii_case(&title) || x.eq_ignore_ascii_case(&place)) {
            self.note(&title, "left out, as you asked");
            return Ok(());
        }
        let known = self.library.games.iter().position(|g| g.place == found.place).or_else(|| self.moved_from(found));
        if let Some(at) = known {
            return self.refresh(at, found);
        }
        let Some(exe) = &found.exe else {
            self.explain_skip(&title, &found.detection.verdict);
            return Ok(());
        };
        if let Some(shortcut) = self.made_by_hand(found) {
            return self.offer_take_over(&shortcut, found);
        }
        match &found.detection.verdict {
            Verdict::Sure => {}
            Verdict::Check(_) if self.options.include_uncertain => {}
            other => {
                self.explain_skip(&title, other);
                return Ok(());
            }
        }
        let Some(target) = self.target(&title, exe) else { return Ok(()) };
        let app_id = appid::allocate(&target.exe, &title, |id| self.ids_in_use.contains(&id));
        self.ids_in_use.insert(app_id);
        self.library.games.push(Game {
            app_id,
            place: found.place.clone(),
            exe: exe.clone(),
            exe_size: found.exe_size,
            product: found.product.clone(),
            title,
            launch_options: String::new(),
            title_edit: None,
            exe_edit: None,
            tool_edit: None,
            excluded: false,
            written: Default::default(),
            tool_written: None,
        });
        self.add(self.library.games.len() - 1)
    }

    /// A known game: put it on this account if it is not there yet, and carry over changes.
    fn refresh(&mut self, at: usize, found: &Found) -> Result<()> {
        let Some(game) = self.library.games.get_mut(at) else { return Ok(()) };
        let title = game.title_edit.clone().unwrap_or_else(|| game.title.clone());
        if game.excluded {
            self.note(&title, "left out, as you asked before");
            return Ok(());
        }
        if let Verdict::StillCopying(_) = found.detection.verdict {
            self.explain_skip(&title, &found.detection.verdict);
            return Ok(());
        }
        if game.place != found.place {
            let old = game.place.clone();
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
        }
        let (app_id, was_added) = (game.app_id, game.written.contains_key(&self.user));
        match self.shortcuts.find(app_id) {
            Some(current) => self.update(at, &current),
            None if was_added && !self.options.add_back => {
                self.note(&title, "you removed this from Steam, so it stays out");
                Ok(())
            }
            None => self.add(at),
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
            icon: String::new(),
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
        let user = self.user;
        if let Some(game) = self.library.games.get_mut(at) {
            game.tool_written = Some(tool);
            game.written
                .insert(user, Written { name: title, exe: target.exe, start_dir: target.start_dir, launch_options });
        }
        Ok(())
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
        for (field, now, last, want) in [
            (Field::Name, &current.name, &mut written.name, &title),
            (Field::Exe, &current.exe, &mut written.exe, &exe),
            (Field::StartDir, &current.start_dir, &mut written.start_dir, &start_dir),
            (Field::LaunchOptions, &current.launch_options, &mut written.launch_options, &launch_options),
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

    fn offer_take_over(&mut self, shortcut: &Shortcut, found: &Found) -> Result<()> {
        let app_id = shortcut.app_id;
        let wanted = match &self.options.take_over {
            TakeOver::None => false,
            TakeOver::All => true,
            TakeOver::Only(ids) => ids.contains(&app_id),
        };
        if !wanted {
            self.note(
                &found.title.text,
                format!("already in Steam as \"{}\" (ID {app_id}), so it was not added again", shortcut.name),
            );
            return Ok(());
        }
        let mut written = std::collections::BTreeMap::new();
        written.insert(
            self.user,
            Written {
                name: shortcut.name.clone(),
                exe: shortcut.exe.clone(),
                start_dir: shortcut.start_dir.clone(),
                launch_options: shortcut.launch_options.clone(),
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
            launch_options: shortcut.launch_options.clone(),
            // What the user set up by hand counts as their choice. A Proton version they picked is kept
            // too, because it was not written by MachineCove.
            title_edit: (!has_default_name).then(|| shortcut.name.clone()),
            exe_edit: Some(exe),
            tool_edit: None,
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

    /// A game whose old folder is gone and whose program matches, if there is exactly one.
    fn moved_from(&self, found: &Found) -> Option<usize> {
        let mut matches = self.library.games.iter().enumerate().filter(|(_, g)| {
            !g.place.exists()
                && g.exe_size == found.exe_size
                && g.product == found.product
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
        let game = self.library.games.get(at)?.clone();
        let title = game.title_edit.unwrap_or(game.title);
        let target = self.target(&title, game.exe_edit.as_ref().unwrap_or(&game.exe))?;
        Some((game.app_id, title, target, game.launch_options))
    }

    /// The paths in Steam's form, or a note if Steam has no way to store them.
    fn target(&mut self, title: &str, exe: &Path) -> Option<Target> {
        let (Some(path), Some(folder)) = (exe.to_str(), exe.parent().and_then(Path::to_str)) else {
            self.note(title, "its path contains characters that are not valid text; rename the folder to add it");
            return None;
        };
        if let Err(problem) = check_path(path) {
            self.note(title, problem.0);
            return None;
        }
        Some(Target { exe: format!("\"{path}\""), start_dir: format!("\"{folder}\"") })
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
            Verdict::NeedsInstalling => "needs installing: only an installer was found".into(),
            Verdict::StillCopying(file) => format!("still copying ({file}); scan again when it has finished"),
            Verdict::Skipped(why) => format!("skipped: {why}"),
            Verdict::NoProgram => "no Windows game found here".into(),
        };
        self.note(title, text);
    }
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
