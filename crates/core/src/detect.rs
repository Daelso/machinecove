//! Picks the program that starts the game, and says why.
//!
//! Every .exe collects points from small rules. Each rule leaves a reason behind, so the choice can
//! be explained and argued with.

use crate::names::{Likeness, likeness, squash, words};
use crate::pe::{PeInfo, Subsystem};
use crate::title::{clean_folder_name, meaningful_product};
use std::cmp::Reverse;

#[derive(Debug, Clone)]
pub enum Program {
    Windows(PeInfo),
    /// Why this file is not something Windows (or Proton) can run.
    NotWindows(String),
}

#[derive(Debug, Clone)]
pub struct ExeFacts {
    /// Path inside the game's folder, with "/" between parts.
    pub path: String,
    pub size: u64,
    pub program: Program,
}

#[derive(Debug, Clone)]
pub struct FolderFacts {
    pub name: String,
    pub exes: Vec<ExeFacts>,
    /// Paths of the other files and folders near the top, used to recognise game engines.
    pub other: Vec<String>,
    /// A file that is still being copied in.
    pub unfinished: Option<String>,
    /// The folder was too big to list in full.
    pub incomplete_listing: bool,
    /// Path of the program that GOG's notes name, if there is such a file.
    pub named: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Sure,
    /// A likely answer that the user should look at, with the reason.
    Check(String),
    NeedsInstalling,
    StillCopying(String),
    /// Another copy of MachineCove is installing it right now.
    Installing,
    /// MachineCove did not finish installing it. The user has to decide what becomes of the folder.
    Interrupted,
    /// Out of scope (an emulator or a recompiled port), with the reason.
    Skipped(String),
    NoProgram,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reason {
    pub points: i32,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ranked {
    pub path: String,
    pub score: i32,
    pub reasons: Vec<Reason>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    pub verdict: Verdict,
    /// Programs that could be the game, best first.
    pub ranked: Vec<Ranked>,
}

const SURE_SCORE: i32 = 45;
const SURE_LEAD: i32 = 15;

/// Emulators by program name, after [`squash`].
const EMULATORS: &[&str] = &[
    "ares",
    "azahar",
    "azaharqt",
    "bizhawk",
    "cemu",
    "citra",
    "citraqt",
    "citron",
    "desmume",
    "dolphin",
    "duckstation",
    "duckstationqt",
    "duckstationqtx64releaseltcg",
    "eden",
    "emuhawk",
    "epsxe",
    "fceux",
    "flycast",
    "lime3ds",
    "mame",
    "melonds",
    "mesen",
    "mgba",
    "mupen64plus",
    "nestopia",
    "pcsx2",
    "pcsx2qt",
    "ppsspp",
    "ppssppwindows",
    "ppssppwindows64",
    "project64",
    "redream",
    "retroarch",
    "rosaliesmupengui",
    "rpcs3",
    "ryujinx",
    "shadps4",
    "snes9x",
    "snes9xx64",
    "sudachi",
    "suyu",
    "vba",
    "visualboyadvance",
    "visualboyadvancem",
    "vita3k",
    "xemu",
    "xenia",
    "xeniacanary",
    "yuzu",
    "zsnes",
];

/// Recompiled and decompiled ports whose names do not say "recomp".
const PORTS: &[&str] = &["soh", "2ship", "2s2h", "starship", "spaghettikart", "sm64", "sm64ex", "sm64coopdx", "reblue"];

/// Old-game runtimes that a real Windows game may ship with and start through.
const RUNTIMES: &[&str] = &["dosbox", "dosboxx", "dosboxstaging", "scummvm"];

pub fn detect(folder: &FolderFacts) -> Detection {
    if let Some(file) = &folder.unfinished {
        return Detection { verdict: Verdict::StillCopying(file.clone()), ranked: Vec::new() };
    }
    let context = Context::new(folder);
    let mut ranked = Vec::new();
    let mut installers = 0;
    for exe in &folder.exes {
        let Program::Windows(info) = &exe.program else { continue };
        match role(exe, info, &context) {
            Role::Installer => installers += 1,
            Role::Support => {}
            Role::Candidate => ranked.push(score(exe, info, &context)),
        }
    }
    ranked.sort_by_key(|r| (!context.is_named(&r.path), Reverse(r.score), r.path.clone()));

    let Some(best) = ranked.first() else {
        let verdict = if installers > 0 { Verdict::NeedsInstalling } else { Verdict::NoProgram };
        return Detection { verdict, ranked };
    };
    let lead = ranked.get(1).map(|second| best.score - second.score);
    let verdict = if context.is_named(&best.path) {
        // Also for an old-game runtime, whose arguments GOG knows too.
        Verdict::Sure
    } else if let Some(why) = out_of_scope(folder, best) {
        Verdict::Skipped(why)
    } else if RUNTIMES.contains(&squash(stem(&best.path)).as_str()) {
        Verdict::Check("this game starts through an old-game runtime and may need launch options".into())
    } else if best.score < SURE_SCORE {
        Verdict::Check("nothing here clearly looks like the game".into())
    } else if lead.is_some_and(|l| l < SURE_LEAD) {
        Verdict::Check("two programs look equally likely".into())
    } else if folder.incomplete_listing {
        Verdict::Check("this folder was too big to look through completely".into())
    } else {
        Verdict::Sure
    };
    Detection { verdict, ranked }
}

struct Context<'a> {
    title: String,
    folder: &'a FolderFacts,
    /// An Unreal game's small starter program sits at the top.
    has_unreal_starter: bool,
    largest: u64,
}

impl<'a> Context<'a> {
    fn new(folder: &'a FolderFacts) -> Self {
        let title = clean_folder_name(&folder.name);
        let has_unreal_starter = folder.exes.iter().any(is_unreal_starter);
        let largest = folder.exes.iter().map(|e| e.size).max().unwrap_or(0);
        Self { title, folder, has_unreal_starter, largest }
    }

    fn is_named(&self, exe: &str) -> bool {
        self.folder.named.as_deref() == Some(exe)
    }

    /// Whether a file or folder sits next to the program.
    fn beside(&self, exe: &str, name: &str) -> bool {
        let dir = exe.rsplit_once('/').map_or("", |(dir, _)| dir);
        let want = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        self.folder.other.iter().any(|o| o.eq_ignore_ascii_case(&want))
    }
}

enum Role {
    Candidate,
    Installer,
    /// Something that is never the game: an uninstaller, a redistributable, a crash reporter.
    Support,
}

fn role(exe: &ExeFacts, info: &PeInfo, context: &Context) -> Role {
    if info.is_dll || info.subsystem == Subsystem::Other {
        return Role::Support;
    }
    if context.is_named(&exe.path) {
        return Role::Candidate;
    }
    let stem = stem(&exe.path);
    let words = words(stem);
    let squashed = squash(stem);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    let contains = |list: &[&str]| list.iter().any(|p| squashed.contains(p));

    if exe.path.rsplit_once('/').is_some_and(|(dirs, _)| dirs.split('/').any(is_support_folder)) {
        return Role::Support;
    }
    // A name that matches the folder is the game, even when it is called something like "Server Tycoon".
    if likeness(stem, &context.title) == Likeness::Same && !built_by_installer(info) {
        return Role::Candidate;
    }
    let support = squashed.starts_with("unins")
        || squashed.starts_with("dotnet")
        || squashed.starts_with("ndp4")
        || contains(&[
            "vcredist",
            "dxsetup",
            "dxwebsetup",
            "directx",
            "oalinst",
            "physx",
            "xnafx",
            "webview2",
            "crashhandler",
            "crashreport",
            "crashpad",
            "crashsender",
            "crashdump",
            "bugreport",
            "errorreport",
            "easyanticheat",
            "battleye",
            "beservice",
            "cefsubprocess",
            "cefprocess",
            "cefsharp",
            "subprocess",
            "notificationhelper",
            "elevationservice",
            "quicksfv",
            "prereq",
            "steamcmd",
            "ffmpeg",
            "ffprobe",
            "7za",
            "curl",
        ])
        || has(&["uninstall", "uninstaller", "redist", "md5", "sfv", "checksum", "pythonw", "python", "node"]);
    if support {
        return Role::Support;
    }
    let installer = built_by_installer(info)
        || squashed == "autorun"
        || has(&["setup", "install", "installer"])
        || squashed.ends_with("setup")
        || squashed.ends_with("installer");
    if installer { Role::Installer } else { Role::Candidate }
}

fn built_by_installer(info: &PeInfo) -> bool {
    ["Comments", "FileDescription", "InternalName", "ProductName"].iter().filter_map(|k| info.string(k)).any(|v| {
        let v = v.to_lowercase();
        ["inno setup", "installshield", "nullsoft install", "nsis", "setup launcher", "installation was built"]
            .iter()
            .any(|p| v.contains(p))
    })
}

fn is_support_folder(dir: &str) -> bool {
    let d = squash(dir);
    d.contains("redist")
        || d.contains("prereq")
        || matches!(
            d.as_str(),
            "directx"
                | "dotnet"
                | "dotnetfx"
                | "vcredist"
                | "installer"
                | "installers"
                | "isdel"
                | "easyanticheat"
                | "battleye"
                | "crashreporter"
                | "support"
                | "thirdparty"
        )
}

fn score(exe: &ExeFacts, info: &PeInfo, context: &Context) -> Ranked {
    let mut reasons = Vec::new();
    let mut add = |points: i32, text: String| reasons.push(Reason { points, text });
    let stem = stem(&exe.path);
    let words = words(stem);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));

    if context.is_named(&exe.path) {
        add(100, "GOG names it as the game".into());
    }
    match exe.path.matches('/').count() {
        0 => add(30, "in the game's top folder".into()),
        1 => add(15, "one folder down".into()),
        2 => {}
        n => add(-5 * i32::try_from(n.min(6)).unwrap_or(6), format!("{n} folders down")),
    }

    let named_like_folder = likeness(stem, &context.title);
    match named_like_folder {
        Likeness::Same => add(40, "named exactly like the folder".into()),
        Likeness::Close => add(25, "named much like the folder".into()),
        Likeness::Some => add(10, "shares a word with the folder's name".into()),
        Likeness::None => {}
    }
    if let Some(product) = info.string("ProductName").and_then(meaningful_product) {
        match likeness(&product, &context.title) {
            Likeness::Same | Likeness::Close => add(25, format!("calls itself \"{product}\", like the folder")),
            Likeness::Some | Likeness::None => add(5, format!("calls itself \"{product}\"")),
        }
    }

    engine_points(exe, stem, context, &mut add);

    match info.subsystem {
        Subsystem::Gui => add(10, "opens a window".into()),
        _ => add(-20, "runs in a text console".into()),
    }
    if named_like_folder != Likeness::Same {
        for (list, points, text) in [
            (
                &["config", "configuration", "configure", "settings", "options", "language"][..],
                -50,
                "looks like a settings tool",
            ),
            (&["update", "updater", "patcher", "patch"][..], -60, "looks like an updater"),
            (&["server", "dedicated"][..], -50, "looks like a server"),
            (
                &["editor", "modkit", "tool", "tools", "benchmark", "viewer", "helper", "console", "debug"][..],
                -40,
                "looks like a side tool",
            ),
            (&["launcher"][..], -10, "looks like a launcher window, not the game itself"),
        ] {
            if has(list) {
                add(points, text.into());
            }
        }
    }
    if exe
        .path
        .split('/')
        .rev()
        .skip(1)
        .any(|d| matches!(squash(d).as_str(), "engine" | "tools" | "extras" | "bonus" | "mods"))
    {
        add(-30, "in a folder for extras".into());
    }
    if exe.size == context.largest && context.folder.exes.len() > 1 {
        add(5, "the largest program here".into());
    }
    let score = reasons.iter().map(|r| r.points).sum();
    Ranked { path: exe.path.clone(), score, reasons }
}

fn engine_points(exe: &ExeFacts, stem: &str, context: &Context, add: &mut impl FnMut(i32, String)) {
    let beside = |name: &str| context.beside(&exe.path, name);
    if is_unreal_starter(exe) {
        add(45, "Unreal's starter program: it opens the real game file further down".into());
    } else if stem.to_lowercase().ends_with("-shipping") {
        if context.has_unreal_starter {
            add(-30, "the Unreal game file, which the starter program opens".into());
        } else {
            add(60, "the Unreal game file, and there is no starter program".into());
        }
    } else if beside(&format!("{stem}_Data")) {
        add(45, "a Unity game: its data folder sits next to it".into());
    } else if beside(&format!("{stem}.pck")) {
        add(45, "a Godot game: its data file sits next to it".into());
    } else if beside("data.win") {
        add(30, "a GameMaker game: its data file sits next to it".into());
    } else if beside("renpy") {
        add(40, "a Ren'Py visual novel".into());
    } else if ["www", "js/rpg_core.js", "js/rmmz_core.js", "Game.rgss3a", "Game.rgss2a", "Game.rgssad", "RPG_RT.ldb"]
        .iter()
        .any(|f| beside(f))
    {
        add(40, "an RPG Maker game".into());
    } else if beside("nw.dll") || beside("package.nw") {
        add(20, "a web-based game with its own player".into());
    }
}

fn is_unreal_starter(exe: &ExeFacts) -> bool {
    let Program::Windows(info) = &exe.program else { return false };
    info.string("OriginalFilename").is_some_and(|n| n.to_lowercase().starts_with("bootstrappackagedgame"))
}

fn out_of_scope(folder: &FolderFacts, best: &Ranked) -> Option<String> {
    let name = squash(stem(&best.path));
    if EMULATORS.contains(&name.as_str()) {
        return Some("an emulator".into());
    }
    let says_recomp = |s: &str| squash(s).contains("recomp");
    let port_data = folder.other.iter().any(|o| {
        let o = o.to_lowercase();
        !o.contains('/') && (o.ends_with(".otr") || o.ends_with(".o2r"))
    });
    (says_recomp(&name) || says_recomp(&folder.name) || PORTS.contains(&name.as_str()) || port_data)
        .then(|| "a recompiled port".into())
}

fn stem(path: &str) -> &str {
    let file = path.rsplit_once('/').map_or(path, |(_, f)| f);
    file.rsplit_once('.').map_or(file, |(s, _)| s)
}
