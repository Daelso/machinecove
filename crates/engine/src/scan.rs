//! Walks game folders. Only names, sizes and .exe headers are read; nothing is run or changed.

use crate::files::{is_changed_since, is_recent};
use crate::gog::{Gog, is_notes};
use crate::installs::read::Memory;
use crate::installs::{Unsettled, WORK_FOLDER};
use crate::library::GogStart;
use crate::noted::{Note, Noted, Unclear};
use crate::offer::{Aside, Offer};
use crate::{Error, Result, offer};
use machinecove_core::detect::{Detection, ExeFacts, FolderFacts, Program, Verdict, detect};
use machinecove_core::gog::Notes;
use machinecove_core::pe;
use machinecove_core::title::{Title, choose, from_gog};
use std::collections::{BTreeSet, VecDeque};
use std::fs::{self, File, Metadata};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_DEPTH: usize = 6;
const MAX_ENTRIES: usize = 50_000;
const MAX_PROGRAMS: usize = 200;
/// Engines are recognised by files near the program, so deeper names are not worth keeping.
const MARKER_DEPTH: usize = 3;
const MAX_MARKERS: usize = 5_000;

#[derive(Debug, Clone)]
pub struct ScanOptions {
    /// A game that changed more recently than this may still be copying. Zero turns the check off.
    pub settle: Duration,
    /// The installers that were read before. Whoever scans more than once keeps it.
    pub installers: Arc<Memory>,
    /// What MachineCove noted about its own installs.
    pub noted: Noted,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self { settle: Duration::from_secs(60), installers: Arc::default(), noted: Noted::default() }
    }
}

impl ScanOptions {
    /// What the window, the errand and the command line all scan with, or their plans would differ.
    ///
    /// The folder is the one for MachineCove's own files. What it says about installs may change at any time, so this is
    /// asked anew for every scan.
    pub fn usual(data: &Path) -> Self {
        Self { noted: Noted::read(data), ..Self::default() }
    }
}

/// One game, or one folder that turned out not to be a game.
#[derive(Debug, Clone)]
pub struct Found {
    /// The game's folder, or the program itself when it lies loose in the scanned folder.
    pub place: PathBuf,
    pub title: Title,
    pub detection: Detection,
    pub exe: Option<PathBuf>,
    pub exe_size: u64,
    pub product: Option<String>,
    /// Every Windows program inside, used to recognise shortcuts that already exist.
    pub programs: Vec<PathBuf>,
    /// What GOG says about everything in this folder: the game, and each DLC.
    pub gog: Vec<Notes>,
    /// How GOG starts it, if `exe` is the program that GOG names.
    pub by_gog: Option<GogStart>,
    /// Set if this is no game, but one of GOG's installers. Then `place` is the installer itself.
    pub installer: Option<Offer>,
    /// GOG's installers in it that are still being copied.
    pub arriving: Vec<Arriving>,
    /// Set if the user has something to decide about how this was installed.
    pub install: Option<Unsettled>,
}

/// An installer from GOG that cannot be read yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Arriving {
    pub exe: PathBuf,
    /// The name it gives itself.
    pub title: String,
}

#[derive(Debug, Clone)]
pub struct ScanResult {
    pub root: PathBuf,
    pub games: Vec<Found>,
    /// Why the folder could not be read, for example because an SD card is not inserted.
    pub problem: Option<String>,
    /// What was passed over on purpose.
    pub asides: Vec<Aside>,
}

pub fn scan(roots: &[PathBuf], options: &ScanOptions) -> Vec<ScanResult> {
    let mut results: Vec<ScanResult> = roots
        .iter()
        .map(|root| {
            let root = std::path::absolute(root).unwrap_or_else(|_| root.clone());
            match scan_root(&root, options) {
                Ok((games, asides)) => ScanResult { root, games, problem: None, asides },
                Err(e) => ScanResult { root, games: Vec::new(), problem: Some(e.to_string()), asides: Vec::new() },
            }
        })
        .collect();
    offer::relate(&mut results, &options.noted);
    results
}

fn scan_root(root: &Path, options: &ScanOptions) -> Result<(Vec<Found>, Vec<Aside>)> {
    let (mut places, mut asides) = (Vec::new(), Vec::new());
    for entry in fs::read_dir(root).map_err(|e| Error::at(root, e))?.flatten() {
        let path = entry.path();
        asides.extend(options.noted.stranger(&path));
        if is_system_folder(&path) {
            continue;
        }
        // A game folder may itself be a link; links inside games are not followed.
        if path.is_dir() || is_exe(&path) {
            places.push(path);
        }
    }
    let mut games: Vec<Found> = in_parallel(&places, |place| look_at(place, options)).into_iter().flatten().collect();
    games.sort_by_cached_key(|g| (g.title.text.to_lowercase(), g.place.clone()));
    asides.sort_by(|a, b| a.place.cmp(&b.place));
    Ok((games, asides))
}

fn look_at(place: &Path, options: &ScanOptions) -> Vec<Found> {
    if !place.is_dir() {
        return loose_program(place, options);
    }
    let listing = Listing::read(place, options);
    group_members(place, &listing, options).unwrap_or_else(|| {
        let found = listing.judge(place);
        listing.with_installers(found, options)
    })
}

/// Judges one folder under another name than its own, also if it was made a moment ago.
pub fn judge(place: &Path, title: &str) -> Found {
    Listing::read(place, &ScanOptions { settle: Duration::ZERO, ..ScanOptions::default() })
        .judge_as(place, place, title)
}

fn loose_program(path: &Path, options: &ScanOptions) -> Vec<Found> {
    // It may be a link into a game, or somebody chose a game's own folder as the games folder.
    let note = options.noted.around(path).itself();
    let listing = Listing {
        programs: vec![path.to_path_buf()],
        changed: path.metadata().is_ok_and(|m| is_fresh(&m, options, note)).then(|| name_of(path)),
        unclear: note.unclear.cloned(),
        ..Listing::default()
    };
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut found = listing.judge_as(path.parent().unwrap_or(path), path, &stem);
    if found.detection.verdict == Verdict::Sure {
        found.detection.verdict = Verdict::Check("a program on its own, without a game folder".into());
    }
    listing.with_installers(found, options)
}

/// The games inside a folder such as "Puzzle Games", or `None` if the folder is itself a game.
fn group_members(place: &Path, listing: &Listing, options: &ScanOptions) -> Option<Vec<Found>> {
    // An interrupted game may have lost the files that would show it is one.
    let is_unclear = options.noted.around(place).itself().unclear.is_some_and(|u| u.verdict.is_some());
    if listing.has_game_files_on_top || is_unclear {
        return None;
    }
    let children: BTreeSet<PathBuf> = listing
        .programs
        .iter()
        .chain(&listing.unfinished)
        .filter_map(|p| p.strip_prefix(place).ok()?.components().next())
        .map(|first| place.join(first))
        .collect();
    if children.len() < 2 {
        return None;
    }
    let members: Vec<(Listing, Found)> = children
        .iter()
        .map(|child| {
            let listing = Listing::read(child, options);
            let found = listing.judge(child);
            (listing, found)
        })
        .collect();
    let clear_games = members
        .iter()
        .map(|(_, found)| found)
        .filter(|m| !is_part_of_a_game(&m.place))
        .filter(|m| m.detection.verdict == Verdict::Sure || must_wait(&m.detection.verdict))
        .count();
    let all = || members.into_iter().flat_map(|(listing, found)| listing.with_installers(found, options)).collect();
    (clear_games >= 2).then(all)
}

/// Whether this is a game that nothing may be done with for now. What the user chose for it has to wait too.
pub(crate) fn must_wait(verdict: &Verdict) -> bool {
    matches!(verdict, Verdict::StillCopying(_) | Verdict::Installing | Verdict::Interrupted)
}

/// Whether something changed so recently that it may still be copying. What an install wrote is complete.
fn is_fresh(about: &Metadata, options: &ScanOptions, note: Note) -> bool {
    is_recent(about, options.settle) && note.finished.is_none_or(|end| is_changed_since(about, end))
}

fn is_part_of_a_game(path: &Path) -> bool {
    let name = name_of(path).to_lowercase();
    ["bin", "x64", "x86", "win", "engine", "game", "data", "tool", "launcher", "extra", "bonus", "mod"]
        .iter()
        .any(|p| name.starts_with(p) && name.len() <= p.len() + 3)
}

#[derive(Default)]
struct Listing {
    programs: Vec<PathBuf>,
    markers: Vec<String>,
    unfinished: Option<PathBuf>,
    changed: Option<String>,
    incomplete: bool,
    has_game_files_on_top: bool,
    /// Names of the files on top that may be GOG's notes.
    notes: Vec<String>,
    gog: Gog,
    /// The folder, or one in it, has something open about its install.
    unclear: Option<Unclear>,
}

impl Listing {
    fn read(place: &Path, options: &ScanOptions) -> Self {
        let mut out = Self::walk(place, options);
        out.gog = Gog::read(place, std::mem::take(&mut out.notes));
        // It may lie deeper than the list goes.
        if let Some(exe) = out.gog.start.as_ref().map(|start| place.join(&start.exe))
            && !out.programs.contains(&exe)
        {
            out.programs.push(exe);
        }
        out
    }

    /// Lists a game folder, nearest files first, within fixed limits.
    fn walk(place: &Path, options: &ScanOptions) -> Self {
        let mut out = Self::default();
        let noted = options.noted.around(place);
        let mut queue = VecDeque::from([(place.to_path_buf(), 0, noted.itself())]);
        let (mut seen, mut has_files) = (0, false);
        while let Some((dir, depth, note)) = queue.pop_front() {
            if out.changed.is_none() && dir.metadata().is_ok_and(|m| is_fresh(&m, options, note)) {
                out.changed = Some(name_of(&dir));
            }
            if let Some(unclear) = note.unclear
                && out.unclear.as_ref().is_none_or(|known| known.verdict.is_none() && unclear.verdict.is_some())
            {
                out.unclear = Some(unclear.clone());
            }
            let Ok(entries) = fs::read_dir(&dir) else {
                out.incomplete = true;
                continue;
            };
            for entry in entries.flatten() {
                seen += 1;
                if seen > MAX_ENTRIES {
                    out.incomplete = true;
                    return out;
                }
                let (Ok(kind), path) = (entry.file_type(), entry.path()) else { continue };
                has_files |= !kind.is_dir();
                // An unfinished install is no game, wherever it lies.
                if name_of(&path).starts_with(WORK_FOLDER) {
                    continue;
                }
                if depth < MARKER_DEPTH
                    && out.markers.len() < MAX_MARKERS
                    && let Ok(inside) = path.strip_prefix(place)
                {
                    out.markers.push(slashed(inside));
                }
                if kind.is_dir() {
                    if depth < MAX_DEPTH {
                        let note = noted.inside(&path, note);
                        queue.push_back((path, depth + 1, note));
                    }
                } else if kind.is_file() {
                    if is_exe(&path) {
                        if out.changed.is_none() && entry.metadata().is_ok_and(|m| is_fresh(&m, options, note)) {
                            out.changed = Some(name_of(&path));
                        }
                        out.programs.push(path);
                    } else if is_unfinished(&path) {
                        out.unfinished.get_or_insert(path);
                        continue;
                    } else if is_reading_matter(&path) {
                        continue;
                    }
                    if depth == 0 {
                        out.has_game_files_on_top = true;
                        out.notes.extend(entry.file_name().into_string().ok().filter(|name| is_notes(name)));
                    }
                }
            }
        }
        if !has_files && !out.incomplete {
            // Something was taken out of it, or nothing has arrived yet.
            out.changed = None;
        }
        out.programs.sort();
        out
    }

    /// Puts GOG's installers in the place of a folder that only needs installing. A folder with a game stays that game,
    /// whatever else lies in it.
    fn with_installers(mut self, mut found: Found, options: &ScanOptions) -> Vec<Found> {
        match found.detection.verdict {
            Verdict::NeedsInstalling => {}
            Verdict::StillCopying(_) => {
                // It is too early to ask them, but a shortcut to an installer is no shortcut to a game.
                let arriving = found
                    .programs
                    .iter()
                    .filter_map(|exe| Some(Arriving { exe: exe.clone(), title: offer::name_in(exe)? }));
                found.arriving = arriving.collect();
                found.programs.retain(|program| !found.arriving.iter().any(|one| one.exe == *program));
                if let Some(own) = found.arriving.iter().find(|one| one.exe == found.place) {
                    found.title.text.clone_from(&own.title);
                }
                return vec![found];
            }
            _ => return vec![found],
        }
        let (mut offered, mut others) = (Vec::new(), Vec::new());
        for (at, program) in std::mem::take(&mut self.programs).into_iter().enumerate() {
            let installer = if at < MAX_PROGRAMS { offer::installer(&program, options) } else { None };
            match installer {
                Some(installer) => offered.push(installer),
                None => others.push(program),
            }
        }
        if offered.is_empty() {
            return vec![found];
        }
        // Installers that are not GOG's still need the user.
        self.programs = others;
        let rest = self.judge(&found.place);
        offered.extend((rest.detection.verdict != Verdict::NoProgram).then_some(rest));
        offered
    }

    fn judge(&self, place: &Path) -> Found {
        self.judge_as(place, place, &name_of(place))
    }

    fn judge_as(&self, base: &Path, place: &Path, name: &str) -> Found {
        let named = self.gog.start.as_ref();
        let mut programs: Vec<&PathBuf> = self.programs.iter().collect();
        // GOG's comes first, or the limit could leave it out.
        programs.sort_by_key(|p| !named.is_some_and(|start| start.is(base, p)));
        programs.truncate(MAX_PROGRAMS);
        let exes: Vec<ExeFacts> = programs
            .iter()
            .map(|p| ExeFacts {
                path: slashed(p.strip_prefix(base).unwrap_or(p)),
                size: p.metadata().map_or(0, |m| m.len()),
                program: File::open(p)
                    .map_err(|e| e.to_string())
                    .and_then(|mut f| pe::read(&mut f).map_err(|e| e.to_string()))
                    .map_or_else(Program::NotWindows, Program::Windows),
            })
            .collect();
        let facts = FolderFacts {
            name: name.to_string(),
            exes,
            other: self.markers.clone(),
            unfinished: self.unfinished.as_deref().map(name_of).or_else(|| self.changed.clone()),
            incomplete_listing: self.incomplete || self.programs.len() > MAX_PROGRAMS,
            named: named.map(|start| slashed(&start.exe)),
        };
        let unclear = self.unclear.as_ref();
        let mut detection = match unclear.and_then(|unclear| unclear.verdict.clone()) {
            // As for a game that is still copying, nothing in it may be started.
            Some(verdict) => Detection { verdict, ranked: Vec::new() },
            None => detect(&facts),
        };
        let best = detection.ranked.first().and_then(|best| {
            let at = facts.exes.iter().position(|e| e.path == best.path)?;
            Some((facts.exes.get(at)?, *programs.get(at)?))
        });
        let product = best.and_then(|(facts, _)| match &facts.program {
            Program::Windows(info) => info.string("ProductName").map(str::to_string),
            Program::NotWindows(_) => None,
        });
        let by_gog = named.filter(|start| best.is_some_and(|(_, exe)| start.is(base, exe))).cloned();
        let title = from_gog(&self.gog.title).unwrap_or_else(|| choose(name, product.as_deref()));
        if by_gog.is_some() && self.gog.is_missing_arguments {
            detection.verdict = Verdict::Check(
                "GOG starts this game with options that cannot be passed on safely, so it may need launch options"
                    .into(),
            );
        } else if let (Verdict::Sure, None, Some(doubt)) = (&detection.verdict, &by_gog, &title.doubt) {
            detection.verdict = Verdict::Check(doubt.clone());
        }
        Found {
            place: place.to_path_buf(),
            title,
            exe: best.map(|(_, path)| path.clone()),
            exe_size: best.map_or(0, |(facts, _)| facts.size),
            product,
            programs: self.programs.clone(),
            detection,
            gog: self.gog.notes.clone(),
            by_gog,
            installer: None,
            arriving: Vec::new(),
            install: unclear.and_then(|unclear| unclear.install.clone()),
        }
    }
}

/// Runs `work` on every item with a few threads and keeps the results in order.
fn in_parallel<T: Sync, R: Send>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(items.len()));
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get()).clamp(1, 8).min(items.len());
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let at = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(at) else { break };
                    let result = work(item);
                    done.lock().unwrap_or_else(|e| e.into_inner()).push((at, result));
                }
            });
        }
    });
    let mut done = done.into_inner().unwrap_or_else(|e| e.into_inner());
    done.sort_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, r)| r).collect()
}

fn extension(path: &Path) -> String {
    path.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn is_exe(path: &Path) -> bool {
    extension(path) == "exe"
}

fn is_unfinished(path: &Path) -> bool {
    matches!(extension(path).as_str(), "filepart" | "crdownload" | "!qb" | "aria2")
}

fn is_reading_matter(path: &Path) -> bool {
    matches!(extension(path).as_str(), "txt" | "nfo" | "md" | "url" | "pdf" | "jpg" | "jpeg" | "png" | "webp")
}

fn is_system_folder(path: &Path) -> bool {
    let name = name_of(path).to_lowercase();
    name.starts_with('.')
        || matches!(
            name.as_str(),
            "steamapps" | "compatdata" | "shadercache" | "lost+found" | "$recycle.bin" | "system volume information"
        )
}

pub(crate) fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

fn slashed(path: &Path) -> String {
    path.components().map(|c| c.as_os_str().to_string_lossy()).collect::<Vec<_>>().join("/")
}
