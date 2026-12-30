use clap::{Args, Parser, Subcommand};
use machinecove_core::detect::Verdict;
use machinecove_core::names::shown;
use machinecove_core::shortcuts::Field;
use machinecove_engine::apply::{self, Job, Outcome, Program, Restart};
use machinecove_engine::backup;
use machinecove_engine::control::{LinuxSteam, SteamControl};
use machinecove_engine::library::Library;
use machinecove_engine::plan::{Change, FileChange, Options, Plan, TakeOver};
use machinecove_engine::scan::{Found, ScanOptions, ScanResult, scan};
use machinecove_engine::steam::{Steam, Tool, User};
use machinecove_engine::update::Updater;
use machinecove_engine::web::Web;
use machinecove_engine::{Error, Result};
use std::io::{IsTerminal, stdin};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

/// Where new versions are published, and the public half of the key they are signed with.
const UPDATE_URL: &str = "https://github.com/Daelso/machinecove/releases/latest/download";
const UPDATE_KEY: &str = include_str!("../../../release.pub");

/// Prints one line. Names and paths come from untrusted files and must not be able to send codes to the
/// terminal or fake extra lines, so the finished line has its control characters written out. All
/// output goes through here, and a format must never contain a line break.
macro_rules! say {
    ($($line:tt)*) => {
        println!("{}", shown(&format!($($line)*)))
    };
}

/// Turns folders of Windows games into Steam library entries.
#[derive(Parser)]
#[command(name = "machinecove", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Show which games are in a folder. Changes nothing.
    Scan {
        #[command(flatten)]
        folders: Folders,
        /// Show why each program was chosen
        #[arg(long)]
        explain: bool,
    },
    /// Add the games to Steam
    Apply {
        #[command(flatten)]
        folders: Folders,
        #[command(flatten)]
        choices: Choices,
        /// Print exactly what would change, and change nothing
        #[arg(long)]
        dry_run: bool,
        /// Close Steam and make the changes without asking
        #[arg(long, conflicts_with = "dry_run")]
        yes: bool,
    },
    /// Take back the last apply, and keep everything that has changed since
    Undo {
        #[command(flatten)]
        place: Place,
        /// Close Steam and make the changes without asking
        #[arg(long)]
        yes: bool,
    },
    /// Put back Steam's complete files from a backup, or list the backups
    Restore {
        /// The number of a backup. Leave it out to see the list
        backup: Option<String>,
        #[command(flatten)]
        place: Place,
        /// Close Steam and make the changes without asking
        #[arg(long)]
        yes: bool,
    },
    /// Add a Linux program to Steam, such as MachineCove's own window
    #[command(hide = true)]
    AddApp {
        program: PathBuf,
        #[arg(long)]
        name: String,
        /// Launch options, as you would type them in Steam
        #[arg(long, default_value = "")]
        options: String,
        #[command(flatten)]
        place: Place,
        /// Close Steam and make the changes without asking
        #[arg(long)]
        yes: bool,
    },
    /// Update MachineCove itself
    Update {
        /// Only say whether there is a new version
        #[arg(long)]
        check: bool,
        /// Go back to the version from before the last update
        #[arg(long, conflicts_with = "check")]
        go_back: bool,
    },
}

#[derive(Args)]
struct Place {
    /// Steam's folder, if it is not in a usual place
    #[arg(long, value_name = "FOLDER")]
    steam_root: Option<PathBuf>,
}

#[derive(Args)]
struct Folders {
    /// Folders that hold your games, one subfolder per game
    #[arg(required = true)]
    folders: Vec<PathBuf>,
    /// Treat a game as still copying if it changed in the last this many seconds
    #[arg(long, default_value_t = 60, value_name = "SECONDS")]
    settle: u64,
}

#[derive(Args)]
struct Choices {
    /// Steam account to add games to, by name or number [default: the last one used]
    #[arg(long)]
    user: Option<String>,
    /// Proton version: a name such as proton_experimental, or the name Steam shows
    #[arg(long, default_value = "proton_experimental")]
    proton: String,
    /// Also add games that are marked "check"
    #[arg(long)]
    include_uncertain: bool,
    /// Leave a game out, by title or folder name (can be repeated)
    #[arg(long, value_name = "GAME")]
    exclude: Vec<String>,
    /// Manage a shortcut you made yourself: its ID, or "all" (can be repeated)
    #[arg(long, value_name = "ID")]
    take_over: Vec<String>,
    /// Remove games from Steam when their folder is gone
    #[arg(long)]
    remove_missing: bool,
    /// Add games again that you removed in Steam
    #[arg(long)]
    add_back: bool,
    #[command(flatten)]
    place: Place,
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Scan { folders, explain } => run_scan(&folders, explain),
        Command::Apply { folders, choices, dry_run, yes } => run_apply(&folders, &choices, dry_run, yes),
        Command::Undo { place, yes } => run_undo(&place, yes),
        Command::Restore { backup, place, yes } => run_restore(backup.as_deref(), &place, yes),
        Command::AddApp { program, name, options, place, yes } => {
            run_add_app(&Program { name: &name, exe: &program, launch_options: &options }, &place, yes)
        }
        Command::Update { check, go_back } => run_update(check, go_back),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("machinecove: {}", shown(&e.to_string()));
            ExitCode::FAILURE
        }
    }
}

fn scan_folders(folders: &Folders) -> Result<Vec<ScanResult>> {
    let results = scan(&folders.folders, &ScanOptions { settle: Duration::from_secs(folders.settle) });
    if let [only] = results.as_slice()
        && let Some(problem) = &only.problem
    {
        return Err(Error::new(problem.clone()));
    }
    Ok(results)
}

fn run_scan(folders: &Folders, explain: bool) -> Result<()> {
    for result in scan_folders(folders)? {
        say!("{}", result.root.display());
        if let Some(problem) = &result.problem {
            say!("  could not be read: {problem}");
        }
        let width = result.games.iter().map(|g| g.title.text.chars().count()).max().unwrap_or(0).min(48);
        for game in &result.games {
            print_game(game, width, explain);
        }
        let ready = result.games.iter().filter(|g| g.detection.verdict == Verdict::Sure).count();
        say!("");
        say!("  {ready} ready, {} other", result.games.len() - ready);
    }
    Ok(())
}

fn print_game(game: &Found, width: usize, explain: bool) {
    let (label, why) = match &game.detection.verdict {
        Verdict::Sure => ("ready", String::new()),
        Verdict::Check(why) => ("check", why.clone()),
        Verdict::NeedsInstalling => ("needs installing", "only an installer was found".into()),
        Verdict::StillCopying(file) => ("still copying", file.clone()),
        Verdict::Skipped(why) => ("skipped", why.clone()),
        Verdict::NoProgram => ("no game", "no Windows game found here".into()),
    };
    let inside = |p: &Path| {
        p.strip_prefix(&game.place).ok().filter(|i| !i.as_os_str().is_empty()).unwrap_or(p).display().to_string()
    };
    let program = game.exe.as_deref().map(inside).unwrap_or_default();
    let details = [program, why].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("  |  ");
    say!("  {label:<17} {:<width$}  {details}", game.title.text);
    if explain {
        for candidate in &game.detection.ranked {
            say!("      {:>4}  {}", candidate.score, candidate.path);
            for reason in &candidate.reasons {
                say!("            {:+}  {}", reason.points, reason.text);
            }
        }
    }
}

fn run_apply(folders: &Folders, choices: &Choices, dry_run: bool, yes: bool) -> Result<()> {
    let data = data_folder()?;
    let steam = find_steam(&choices.place)?;
    let library = data.join("library.json");
    let users = steam.users()?;
    let user = pick_user(&users, choices.user.as_deref(), Library::load(&library)?.last_user)?;
    let options = Options {
        tool: choices.proton.clone(),
        take_over: take_over(&choices.take_over)?,
        include_uncertain: choices.include_uncertain,
        remove_missing: choices.remove_missing,
        add_back: choices.add_back,
        exclude: choices.exclude.clone(),
        ..Options::default()
    };
    let scans = scan_folders(folders)?;
    let job = Job {
        steam: &steam,
        user: user.id,
        library: &library,
        backups: &data.join("backups"),
        scans: &scans,
        options: &options,
    };
    let plan = job.preview()?;
    if dry_run {
        say!("Dry run: nothing has been changed.");
        say!("");
    }
    print_plan(&plan, &steam, user, &users);
    if dry_run || plan.changes.is_empty() {
        return Ok(());
    }
    if !plan.problems.is_empty() {
        return Err(Error::new(format!("nothing was changed. {}", plan.problems.join(" "))));
    }
    let control = LinuxSteam::new(&steam.root);
    confirm(&control, yes)?;
    finish(&apply::apply(&job, &plan, &control, &mut |step| say!("{step}..."))?);
    Ok(())
}

fn run_add_app(program: &Program, place: &Place, yes: bool) -> Result<()> {
    let (data, steam) = (data_folder()?, find_steam(place)?);
    let library = data.join("library.json");
    let users = steam.users()?;
    let user = pick_user(&users, None, Library::load(&library)?.last_user)?;
    say!("This adds {} to Steam for {}.", program.name, describe(user));
    let control = LinuxSteam::new(&steam.root);
    confirm(&control, yes)?;
    let mut progress = |step: &str| say!("{step}...");
    finish(&apply::add_program(&steam, user.id, &library, &data.join("backups"), program, &control, &mut progress)?);
    Ok(())
}

fn run_undo(place: &Place, yes: bool) -> Result<()> {
    let (data, steam) = (data_folder()?, find_steam(place)?);
    let backups = data.join("backups");
    let target = apply::last_apply(&steam, &backups)?;
    say!("This takes back:");
    for line in &target.details.summary {
        say!("  {line}");
    }
    let control = LinuxSteam::new(&steam.root);
    confirm(&control, yes)?;
    finish(&apply::undo(&steam, &data.join("library.json"), &backups, &control, &mut |step| say!("{step}..."))?);
    Ok(())
}

fn run_restore(asked: Option<&str>, place: &Place, yes: bool) -> Result<()> {
    let backups = data_folder()?.join("backups");
    let Some(asked) = asked else {
        let all = backup::list(&backups)?;
        if all.is_empty() {
            say!("There are no backups yet.");
        }
        for b in all {
            say!("{} UTC{}", b.id, if b.details.undone { "   (no longer in effect)" } else { "" });
            for line in &b.details.summary {
                say!("  {line}");
            }
        }
        return Ok(());
    };
    let steam = find_steam(place)?;
    let target = backup::find(&backups, asked)?;
    say!("This puts back Steam's complete files from just before backup {}.", target.id);
    say!("Anything changed in Steam since then is lost, and Steam may ask you to sign in again.");
    say!("To take back only MachineCove's last change, use: machinecove undo");
    let control = LinuxSteam::new(&steam.root);
    confirm(&control, yes)?;
    let library = data_folder()?.join("library.json");
    let mut progress = |step: &str| say!("{step}...");
    finish(&apply::whole_files(&steam, &library, &backups, &target.id, &control, &mut progress)?);
    Ok(())
}

fn run_update(check: bool, go_back: bool) -> Result<()> {
    let exe =
        std::env::current_exe().map_err(|e| Error::new(format!("cannot tell where this program is installed: {e}")))?;
    let base = std::env::var("MACHINECOVE_UPDATE_URL").unwrap_or_else(|_| UPDATE_URL.into());
    let updater = Updater {
        base: base.trim_end_matches('/'),
        key: UPDATE_KEY.lines().last().unwrap_or_default().trim(),
        current: env!("CARGO_PKG_VERSION"),
        exe: &exe,
        download: &Web::patient(),
    };
    if go_back {
        updater.go_back()?;
        say!("Went back to the version from before the last update.");
        return Ok(());
    }
    let Some(release) = updater.check()? else {
        say!("MachineCove {} is the newest version.", env!("CARGO_PKG_VERSION"));
        return Ok(());
    };
    if check {
        say!("MachineCove {} is available. To install it: machinecove update", release.version);
        return Ok(());
    }
    say!("Downloading MachineCove {}...", release.version);
    updater.install(&release)?;
    say!("Updated to {}. To go back: machinecove update --go-back", release.version);
    Ok(())
}

/// Asks before Steam is closed. A script has to say `--yes`.
fn confirm(control: &dyn SteamControl, yes: bool) -> Result<()> {
    if !yes && !stdin().is_terminal() {
        return Err(Error::new("nothing was changed. Add --yes to go ahead without being asked."));
    }
    let state = apply::check_ready(control)?;
    if yes {
        return Ok(());
    }
    say!("");
    say!(
        "{}Go ahead? Type y and press Enter.",
        if state.steam_running { "Steam will close for a moment and start again. " } else { "" }
    );
    let mut answer = String::new();
    stdin().read_line(&mut answer).map_err(|e| Error::new(format!("no answer: {e}")))?;
    if matches!(answer.trim().to_lowercase().as_str(), "y" | "yes") {
        Ok(())
    } else {
        Err(Error::new("nothing was changed."))
    }
}

fn finish(outcome: &Outcome) {
    match &outcome.restart {
        Restart::Started | Restart::WasNotRunning => say!("Done."),
        Restart::Failed(why) => say!("Done, but please start Steam yourself: {why}."),
    }
    say!("Backup {} was made first. To take this back: machinecove undo", outcome.backup);
}

fn find_steam(place: &Place) -> Result<Steam> {
    match &place.steam_root {
        Some(root) => Steam::open(root),
        None => Steam::find(&home()?).into_iter().next().ok_or_else(|| {
            Error::new("Steam was not found in your home folder. Start Steam once, or use --steam-root.")
        }),
    }
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty()).ok_or_else(|| Error::new("no home folder is set"))
}

/// Where MachineCove keeps its own list and the backups.
fn data_folder() -> Result<PathBuf> {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    Ok(match data {
        Some(data) => data,
        None => home()?.join(".local/share"),
    }
    .join("machinecove"))
}

fn pick_user<'a>(users: &'a [User], asked: Option<&str>, last: Option<u32>) -> Result<&'a User> {
    let names = || users.iter().map(describe).collect::<Vec<_>>().join(", ");
    match asked {
        Some(asked) => users
            .iter()
            .find(|u| u.name.eq_ignore_ascii_case(asked) || u.id.to_string() == asked)
            .ok_or_else(|| Error::new(format!("no Steam account called \"{asked}\" here. Found: {}", names()))),
        None => users
            .iter()
            .find(|u| Some(u.id) == last)
            .or_else(|| users.first())
            .ok_or_else(|| Error::new("no Steam account has signed in here yet")),
    }
}

fn describe(user: &User) -> String {
    format!("{} ({})", user.name, user.id)
}

fn take_over(asked: &[String]) -> Result<TakeOver> {
    if asked.is_empty() {
        return Ok(TakeOver::None);
    }
    if asked.iter().any(|a| a.eq_ignore_ascii_case("all")) {
        return Ok(TakeOver::All);
    }
    let ids = asked.iter().map(|a| a.parse().map_err(|_| Error::new(format!("\"{a}\" is not a shortcut ID"))));
    Ok(TakeOver::Only(ids.collect::<Result<_>>()?))
}

fn print_plan(plan: &Plan, steam: &Steam, user: &User, users: &[User]) {
    let tools = steam.tools().0;
    say!("Steam    {}", steam.root.display());
    let others: Vec<String> = users.iter().filter(|u| u.id != user.id).map(describe).collect();
    let choice = if others.is_empty() { String::new() } else { format!("   (--user can pick: {})", others.join(", ")) };
    say!("Account  {}{choice}", describe(user));

    say!("");
    say!("Changes");
    if plan.changes.is_empty() {
        say!("  nothing; Steam is up to date");
    }
    for change in &plan.changes {
        print_change(change, &tools);
    }
    if !plan.notes.is_empty() {
        say!("");
        say!("Left alone");
        for note in &plan.notes {
            say!("  {}: {}", note.title, note.text);
        }
    }
    if !plan.problems.is_empty() {
        say!("");
        say!("To sort out before applying");
        for problem in &plan.problems {
            say!("  {problem}");
        }
    }
    say!("");
    say!("Files");
    print_file(&plan.shortcuts);
    print_file(&plan.config);
}

fn print_change(change: &Change, tools: &[Tool]) {
    let tool = |name: &str| match tools.iter().find(|t| t.name == name) {
        Some(t) if t.display_name != name => format!("{} ({name})", t.display_name),
        _ => name.to_string(),
    };
    match change {
        Change::Add { app_id, title, exe, start_dir, launch_options, tool: name, old_prefix } => {
            say!("  + add {title}");
            say!("      ID        {app_id}");
            say!("      Program   {exe}");
            say!("      Start in  {start_dir}");
            if !launch_options.is_empty() {
                say!("      Options   {launch_options}");
            }
            say!("      Proton    {}", tool(name));
            if *old_prefix {
                say!("      Saves     Proton data with this ID already exists and will be used");
            }
        }
        Change::Update { title, field, from, to, .. } => {
            let field = match field {
                Field::Name => "title",
                Field::Exe => "program",
                Field::StartDir => "start folder",
                Field::Icon => "icon",
                Field::LaunchOptions => "launch options",
            };
            say!("  ~ change {title}: {field}");
            say!("      from  {from}");
            say!("      to    {to}");
        }
        Change::TakeOver { app_id, title, exe } => {
            say!("  = manage {title}, which you added yourself");
            say!("      ID        {app_id} (kept)");
            say!("      Program   {exe}");
        }
        Change::SetTool { title, from, to, .. } => {
            let from = from.as_deref().map_or("Steam's default".to_string(), tool);
            say!("  ~ change {title}: Proton");
            say!("      from  {from}");
            say!("      to    {}", tool(to));
        }
        Change::Remove { app_id, title, .. } => {
            say!("  - remove {title}");
            say!("      ID        {app_id}");
            say!("      Saves     kept (its Proton data is not deleted)");
        }
    }
}

fn print_file(file: &FileChange) {
    let what = if file.before == file.after {
        "unchanged".to_string()
    } else if file.before.is_empty() {
        format!("new, {} bytes", file.after.len())
    } else {
        format!("{} -> {} bytes, after a backup", file.before.len(), file.after.len())
    };
    say!("  {}  ({what})", file.path.display());
}
