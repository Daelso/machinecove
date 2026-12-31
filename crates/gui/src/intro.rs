//! The introduction: five pages of the side panel that explain MachineCove and set it up on the way.

use crate::menu::{Act, Page, Row, Sheet, what_happens};
use crate::saves::count;
use crate::session::{State, View, name, tool_name};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    Welcome,
    Folder,
    Proton,
    Adding,
    Ready,
}

const ALL: [Stop; 5] = [Stop::Welcome, Stop::Folder, Stop::Proton, Stop::Adding, Stop::Ready];

/// How far along this page is, in words.
pub fn progress(stop: Stop) -> String {
    let at = ALL.iter().position(|s| *s == stop).map_or(1, |i| i + 1);
    format!("Step {at} of {}", ALL.len())
}

pub fn sheet(stop: Stop, view: &View) -> Sheet {
    match stop {
        Stop::Welcome => welcome(view),
        Stop::Folder => folder(view),
        Stop::Proton => proton(view),
        Stop::Adding => adding(view),
        Stop::Ready => ready(view),
    }
}

fn next(label: &str, stop: Stop) -> Row {
    Row::new(label, "", Act::Open(Page::Intro(stop)))
}

fn welcome(view: &View) -> Sheet {
    let text = "MachineCove adds the Windows games you already have to your Steam library, so you can start them \
                like any other game.\n\n\
                You copy games into a folder. MachineCove finds the program that starts each one, gives it a title \
                and a cover, and sets up Proton, which runs Windows games on Linux.\n\n\
                It never changes or moves the games themselves.";
    let skip = if view.settings.introduced { "Close the introduction" } else { "Skip the introduction" };
    Sheet {
        title: "Welcome to MachineCove".into(),
        text: text.into(),
        rows: vec![next("Start", Stop::Folder), Row::new(skip, "", Act::EndIntro)],
    }
}

fn folder(view: &View) -> Sheet {
    let title = "Where are your games?".to_string();
    let folders = &view.settings.folders;
    if folders.is_empty() {
        let text = "Choose the folder that holds your games, with one folder in it for each game:\n\n\
                    Games\n      Moon Quest\n      Tiny Farm\n\n\
                    Installers from GOG can lie beside them. The folder can be on this machine, an SD card or a drive. \
                    You can add more folders later.";
        let rows =
            vec![Row::new("Choose a folder", "", Act::Open(Page::Browse(None))), next("Do this later", Stop::Proton)];
        return Sheet { title, text: text.into(), rows };
    }
    let list = folders.iter().map(|f| f.display().to_string()).collect::<Vec<_>>().join("\n");
    let change = Row::new("Change folders", "", Act::Open(Page::Folders));
    let found = view.entries.iter().filter(|e| e.game.is_some()).count();
    let installers = view.entries.iter().filter(|e| e.state == State::Installer).count();
    let unready = view.entries.iter().filter(|e| e.state == State::NotReady).count();
    let (said, rows) = if view.looking {
        ("Looking for games...".to_string(), vec![next("Next", Stop::Proton), change])
    } else if !view.unread.is_empty() {
        (format!("Could not be read: {}", view.unread.join("; ")), vec![next("Next", Stop::Proton), change])
    } else if view.trouble.is_some() {
        let said = "MachineCove shows what is inside once it has found Steam. That comes next.";
        (said.into(), vec![next("Next", Stop::Proton), change])
    } else if found + installers == 0 {
        let said = "No games in here yet. Each game needs a folder of its own. If you have not copied any yet, go on: \
                    they show up by themselves later.";
        (said.into(), vec![next("Next", Stop::Proton), change])
    } else {
        let all = [(found, "game"), (installers, "installer")].into_iter().filter(|(n, _)| *n > 0);
        let all = all.map(|(n, what)| count(n, what)).collect::<Vec<_>>().join(" and ");
        let rest = match unready {
            0 => String::new(),
            1 => " 1 is not ready yet, and its page says why.".into(),
            n => format!(" {n} are not ready yet, and their pages say why."),
        };
        (format!("Found {all}.{rest}"), vec![next("Next", Stop::Proton), change])
    };
    Sheet { title, text: format!("{list}\n\n{said}"), rows }
}

fn proton(view: &View) -> Sheet {
    if let Some(trouble) = &view.trouble {
        return Sheet {
            title: "Steam is not ready".into(),
            text: format!("{trouble}\n\nMachineCove needs Steam installed, with your account signed in once."),
            rows: vec![Row::new("Look again", "", Act::Scan), next("Go on without it", Stop::Adding)],
        };
    }
    let wanted = view.settings.options().tool;
    let tool = view.tools.iter().find(|t| t.name == wanted);
    let mut rows = vec![next("Next", Stop::Adding)];
    let mut text = "Proton runs Windows games on Linux. Proton Experimental is a good choice for most games. If one \
                    game needs another version, you can choose it for that game alone."
        .to_string();
    let missing = tool.filter(|t| !t.installed).and_then(|t| Some((t, t.app_id?)));
    if let Some((tool, id)) = missing {
        text += &format!("\n\n{} is not installed yet. Steam can do that now.", tool.display_name);
        rows.insert(0, Row::new(format!("Install {}", tool.display_name), "Steam opens it", Act::Install(id)));
        rows.push(Row::new("Look again", "", Act::Scan));
    }
    rows.push(Row::new("Proton for new games", tool_name(&view.tools, &wanted), Act::Open(Page::Proton(None))));
    let user = view.users.iter().find(|(id, _)| *id == view.user).map(|(_, n)| n.as_str()).unwrap_or_default();
    if view.users.len() > 1 {
        text += "\n\nMore than one person uses this Steam, so check the account too.";
        rows.push(Row::new("Steam account", user, Act::Open(Page::Accounts)));
    }
    Sheet { title: "Proton and Steam".into(), text, rows }
}

fn adding(view: &View) -> Sheet {
    let text = format!(
        "Tick the games you want and choose \"Add to Steam\". You see every change before it is made.\n\n{} The menu \
         can take the last change back.\n\n\
         Covers come from Steam's store, so the titles of your games are sent there. A game without one gets a \
         painted cover, and you can pick another at any time.",
        what_happens(view)
    );
    Sheet { title: "How adding works".into(), text, rows: vec![next("Next", Stop::Ready)] }
}

fn ready(view: &View) -> Sheet {
    let buttons = if view.keyboard {
        "Arrow keys: look around\nEnter: tick a game, or leave it out\nO: title, cover, program and Proton\n\
         X: add to Steam\nEsc: the menu"
    } else {
        "D-pad: look around\nA: tick a game, or leave it out\nY: title, cover, program and Proton\n\
         X: add to Steam\n☰: the menu"
    };
    let mut rows = vec![Row::new("Show my games", "", Act::EndIntro)];
    let mut text = buttons.to_string();
    if !view.own_entry && view.trouble.is_none() {
        rows.push(Row::new("Put MachineCove in Steam", "Opens it from Gaming Mode", Act::Open(Page::AddSelf)));
        text += "\n\nPut MachineCove itself in Steam to open it from Gaming Mode with a controller. The menu has this \
                 too.";
    }
    if let [one] = view.settings.folders.as_slice() {
        text += &format!("\n\nNew games you copy into {} show up here.", name(one));
    }
    Sheet { title: "You are ready".into(), text, rows }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use crate::covers::Source;
    use crate::session::{Entry, Game};
    use machinecove_engine::art::Look;
    use machinecove_engine::plan::Launch;
    use machinecove_engine::steam::Tool;

    fn labels(sheet: &Sheet) -> Vec<&str> {
        sheet.rows.iter().map(|r| r.label.as_str()).collect()
    }

    fn view(installed: bool) -> View {
        let mut view = View::default();
        view.settings.folders.push("/games".into());
        view.tools.push(Tool {
            name: "proton_experimental".into(),
            display_name: "Proton Experimental".into(),
            aliases: vec![],
            app_id: Some(7),
            installed,
        });
        view
    }

    fn entry(state: State) -> Entry {
        let (key, title) = ("/games/Ox".to_string(), "Ox".to_string());
        let game = Game {
            place: "/games/Ox".into(),
            exe: None,
            programs: vec![],
            tool: String::new(),
            launch: Launch::default(),
            look: Look::default(),
            app_id: None,
            shared_by: vec![],
        };
        Entry {
            key,
            title,
            about: String::new(),
            source: Source::None,
            state,
            ticked: true,
            game: Some(game),
            offer: None,
            install: None,
        }
    }

    /// Follows the first way forward from every page, whatever state the computer is in.
    #[test]
    fn whoever_chooses_the_first_folder_hears_of_installers() {
        let s = sheet(Stop::Folder, &View::default());
        assert!(s.text.contains("Installers from GOG can lie beside them."), "{}", s.text);
    }

    #[test]
    fn it_always_leads_to_the_end() {
        let trouble = View { trouble: Some("Steam was not found.".into()), ..View::default() };
        for view in [View::default(), view(true), view(false), trouble] {
            let mut seen = vec![Stop::Welcome];
            while *seen.last().unwrap() != Stop::Ready {
                let sheet = sheet(*seen.last().unwrap(), &view);
                let on = sheet.rows.iter().find_map(|r| match r.act {
                    Act::Open(Page::Intro(stop)) => Some(stop),
                    _ => None,
                });
                seen.push(on.unwrap());
            }
            assert_eq!(seen, ALL);
            assert_eq!(sheet(Stop::Ready, &view).rows[0].act, Act::EndIntro);
        }
        assert_eq!(progress(Stop::Folder), "Step 2 of 5");
    }

    #[test]
    fn choosing_a_folder_shows_what_was_found() {
        let first = sheet(Stop::Folder, &View::default());
        assert_eq!(first.rows[0].act, Act::Open(Page::Browse(None)));
        let mut v = view(true);
        let none = sheet(Stop::Folder, &v);
        assert!(none.text.contains("No games in here yet"));
        v.entries = vec![entry(State::Waiting), entry(State::NotReady)];
        let s = sheet(Stop::Folder, &v);
        assert!(s.text.contains("/games") && s.text.contains("Found 2 games. 1 is not ready yet"), "{}", s.text);
        let installer = Entry { game: None, ..entry(State::Installer) };
        v.entries.push(installer.clone());
        let with_one = sheet(Stop::Folder, &v).text;
        assert!(with_one.contains("Found 2 games and 1 installer. 1 is not ready yet"), "{with_one}");
        let only = View { entries: vec![installer.clone(), installer], ..v.clone() };
        assert!(sheet(Stop::Folder, &only).text.contains("Found 2 installers."));
        v.looking = true;
        let looking = sheet(Stop::Folder, &v);
        assert!(looking.text.contains("Looking for games"));
        // The page changes by itself, so a row must not become another one under the user's thumb.
        assert!(labels(&looking) == labels(&none) && labels(&s) == labels(&none));
    }

    #[test]
    fn a_missing_proton_or_steam_is_explained() {
        assert_eq!(labels(&sheet(Stop::Proton, &view(true))), ["Next", "Proton for new games"]);
        let s = sheet(Stop::Proton, &view(false));
        assert_eq!(s.rows[0].act, Act::Install(7));
        let trouble = View { trouble: Some("Steam was not found.".into()), ..view(true) };
        let s = sheet(Stop::Proton, &trouble);
        assert!(s.text.contains("Steam was not found.") && s.rows[0].act == Act::Scan);
        assert_eq!(labels(&sheet(Stop::Ready, &trouble)), ["Show my games"]);
    }
}
