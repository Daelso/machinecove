use clap::{Args, Parser, Subcommand};
use machinecove_core::detect::Verdict;
use machinecove_core::shortcuts::Field;
use machinecove_engine::library::Library;
use machinecove_engine::plan::{Change, FileChange, Options, Plan, TakeOver, plan};
use machinecove_engine::scan::{Found, ScanOptions, ScanResult, scan};
use machinecove_engine::steam::{Steam, Tool, User};
use machinecove_engine::{Error, Result};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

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
    },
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
    /// Steam's folder, if it is not in a usual place
    #[arg(long, value_name = "FOLDER")]
    steam_root: Option<PathBuf>,
}

fn main() -> ExitCode {
    let result = match Cli::parse().command {
        Command::Scan { folders, explain } => run_scan(&folders, explain),
        Command::Apply { folders, choices, dry_run } => run_apply(&folders, &choices, dry_run),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("machinecove: {e}");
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
        println!("{}", result.root.display());
        if let Some(problem) = &result.problem {
            println!("  could not be read: {problem}");
        }
        let width = result.games.iter().map(|g| g.title.text.chars().count()).max().unwrap_or(0).min(48);
        for game in &result.games {
            print_game(game, width, explain);
        }
        let ready = result.games.iter().filter(|g| g.detection.verdict == Verdict::Sure).count();
        println!("\n  {ready} ready, {} other", result.games.len() - ready);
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
    println!("  {label:<17} {:<width$}  {details}", game.title.text);
    if explain {
        for candidate in &game.detection.ranked {
            println!("      {:>4}  {}", candidate.score, candidate.path);
            for reason in &candidate.reasons {
                println!("            {:+}  {}", reason.points, reason.text);
            }
        }
    }
}

fn run_apply(folders: &Folders, choices: &Choices, dry_run: bool) -> Result<()> {
    if !dry_run {
        return Err(Error::new("writing to Steam is not built yet. Add --dry-run to see what would change."));
    }
    let home = home()?;
    let steam = match &choices.steam_root {
        Some(root) => Steam::open(root)?,
        None => Steam::find(&home).into_iter().next().ok_or_else(|| {
            Error::new("Steam was not found in your home folder. Start Steam once, or use --steam-root.")
        })?,
    };
    let library = Library::load(&library_path(&home))?;
    let users = steam.users()?;
    let user = pick_user(&users, choices.user.as_deref(), library.last_user)?;
    let options = Options {
        tool: choices.proton.clone(),
        take_over: take_over(&choices.take_over)?,
        include_uncertain: choices.include_uncertain,
        remove_missing: choices.remove_missing,
        add_back: choices.add_back,
        exclude: choices.exclude.clone(),
    };
    let plan = plan(&steam, user.id, &library, &scan_folders(folders)?, &options)?;
    print_plan(&plan, &steam, user, &users);
    Ok(())
}

fn home() -> Result<PathBuf> {
    std::env::home_dir().filter(|h| !h.as_os_str().is_empty()).ok_or_else(|| Error::new("no home folder is set"))
}

fn library_path(home: &Path) -> PathBuf {
    let data = std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute());
    data.unwrap_or_else(|| home.join(".local/share")).join("machinecove/library.json")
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
    println!("Dry run: nothing has been changed.\n");
    println!("Steam    {}", steam.root.display());
    let others: Vec<String> = users.iter().filter(|u| u.id != user.id).map(describe).collect();
    let choice = if others.is_empty() { String::new() } else { format!("   (--user can pick: {})", others.join(", ")) };
    println!("Account  {}{choice}", describe(user));

    println!("\nWould change");
    if plan.changes.is_empty() {
        println!("  nothing; Steam is up to date");
    }
    for change in &plan.changes {
        print_change(change, &tools);
    }
    if !plan.notes.is_empty() {
        println!("\nLeft alone");
        for note in &plan.notes {
            println!("  {}: {}", note.title, note.text);
        }
    }
    if !plan.problems.is_empty() {
        println!("\nTo sort out before applying");
        for problem in &plan.problems {
            println!("  {problem}");
        }
    }
    println!("\nFiles");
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
            println!("  + add {title}");
            println!("      ID        {app_id}");
            println!("      Program   {exe}");
            println!("      Start in  {start_dir}");
            if !launch_options.is_empty() {
                println!("      Options   {launch_options}");
            }
            println!("      Proton    {}", tool(name));
            if *old_prefix {
                println!("      Saves     Proton data with this ID already exists and will be used");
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
            println!("  ~ change {title}: {field}\n      from  {from}\n      to    {to}");
        }
        Change::TakeOver { app_id, title, exe } => {
            println!(
                "  = manage {title}, which you added yourself\n      ID        {app_id} (kept)\n      Program   {exe}"
            );
        }
        Change::SetTool { title, from, to, .. } => {
            let from = from.as_deref().map_or("Steam's default".to_string(), tool);
            println!("  ~ change {title}: Proton\n      from  {from}\n      to    {}", tool(to));
        }
        Change::Remove { app_id, title, .. } => {
            println!(
                "  - remove {title}\n      ID        {app_id}\n      Saves     kept (its Proton data is not deleted)"
            );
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
    println!("  {}  ({what})", file.path.display());
}
