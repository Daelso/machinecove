//! What goes in with a game: which of its DLC, in which language, and what follows from that for the whole install.

use super::{InstallsPage, InstallsView, Pick, Room, folder, offered, open, pick, room, sentence};
use crate::menu::{Act, Page, Row, Sheet};
use crate::saves::{back, first_few, page, readable, start};
use crate::session::{View, name};
use machinecove_core::gog::{Language, Wants};
use machinecove_engine::installs::Fit;
use machinecove_engine::installs::read::Setup;
use machinecove_engine::offer::Offer;
use machinecove_engine::size::size_in_words;

/// A game and the DLC for it, in one choice of language and bits. Which of them can go in follows from nothing else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Together {
    pub game: Setup,
    pub addons: Vec<Setup>,
    pub wants: Wants,
}

/// What would be installed as things are ticked now.
pub(super) struct Choice<'a> {
    pub game: &'a Setup,
    pub wants: Wants,
    /// GOG's codes of the languages to choose from.
    pub languages: Vec<&'a String>,
    pub asks_language: bool,
    pub dlc: Vec<Dlc<'a>>,
    /// Whether the worker has looked at the DLC. Before that, what is ticked is only a guess.
    pub is_known: bool,
    /// Other installers that are not ready. Each could be DLC for this game.
    pub coming: Vec<String>,
}

pub(super) struct Dlc<'a> {
    pub name: String,
    /// `None` if its installer cannot be used.
    setup: Option<&'a Setup>,
    state: Ticked,
    bytes: u64,
}

enum Ticked {
    On,
    Off,
    /// It cannot go in, for this reason: in short, and with what can be done.
    Never(String, String),
}

impl<'a> Choice<'a> {
    /// `None` if this is no installer that can be used as it is.
    pub fn of(key: &str, view: &'a View) -> Option<Self> {
        let Offer::Ready { setup: game, addons, unusable, coming } = offered(key, view)?.1 else { return None };
        let languages = languages(game, addons);
        let wants = Wants { language: language(game, &languages, view), bits: game.bits() };
        let fits = view.installers.fits(game, addons, &wants);
        let more = More { installers: &view.installers, wants: &wants, has_languages: languages.len() > 1 };
        let mut dlc = ticked(game, addons, fits.unwrap_or_default(), &more);
        let asks_language = languages.len() > 1
            && (game.asks_language
                || addons.iter().zip(&dlc).any(|(addon, one)| {
                    let differs = addon.asks_language || languages.iter().any(|code| !addon.has_language(code));
                    differs && (one.is_on() || !addon.has_language(&wants.language))
                }));
        dlc.extend(unusable.iter().map(|one| {
            let why = sentence(&one.refusal.to_string());
            Dlc { name: short_name(game, &one.title), setup: None, state: Ticked::Never(why.clone(), why), bytes: 0 }
        }));
        let is_known = addons.is_empty() || fits.is_some();
        let coming = coming.iter().map(|title| start(&short_name(game, title), 40)).collect();
        Some(Self { game, wants, languages, asks_language, dlc, is_known, coming })
    }

    /// The installers for all that goes in: the game first.
    pub fn setups(&self) -> impl Iterator<Item = &'a Setup> {
        let game = self.game;
        [game].into_iter().chain(self.dlc.iter().filter(|one| one.is_on()).filter_map(|one| one.setup))
    }

    pub fn together(&self) -> Together {
        let addons = self.dlc.iter().filter_map(|one| one.setup).cloned().collect();
        Together { game: self.game.clone(), addons, wants: self.wants.clone() }
    }

    /// Why the game may not start, each reason once. Those of a DLC begin with its name.
    pub fn concerns(&self) -> Vec<String> {
        let mut all: Vec<String> = self.game.concerns.iter().map(ToString::to_string).collect();
        for (one, setup) in self.dlc.iter().filter(|one| one.is_on()).filter_map(|one| Some((one, one.setup?))) {
            let new = setup.concerns.iter().filter(|concern| !self.game.concerns.contains(concern));
            all.extend(new.map(|concern| format!("{}: {concern}", start(&one.name, 30))));
        }
        all
    }

    /// What Proton brings itself.
    pub fn brings(&self) -> Vec<&'static str> {
        let mut all = Vec::new();
        for name in self.setups().flat_map(|setup| &setup.brings) {
            if !all.contains(name) {
                all.push(*name);
            }
        }
        all
    }

    /// Those of the DLC that have files only for other languages than this one.
    pub fn without(&self, code: &str) -> Vec<String> {
        let lacks = |one: &&Dlc| one.setup.is_some_and(|setup| !setup.has_language(code));
        self.dlc.iter().filter(lacks).map(|one| one.name.clone()).collect()
    }

    /// The row on the game's page. `None` if there are no DLC.
    pub fn row(&self) -> Option<Row> {
        if self.dlc.is_empty() {
            return None;
        }
        let act = open(InstallsPage::Dlc(self.game.exe.to_string_lossy().into_owned()));
        if !self.is_known {
            return Some(Row::new("DLC", "Looking at them", act));
        }
        let left_out: Vec<String> = self.dlc.iter().filter(|one| !one.is_on()).map(|one| one.name.clone()).collect();
        let (all, on) = (self.dlc.len(), self.dlc.len() - left_out.len());
        let detail = match left_out.as_slice() {
            [] if self.coming.is_empty() => "All of them go in".into(),
            [] => "All that are ready go in".into(),
            _ if on == 0 => "None of them goes in".into(),
            [one, other] => format!("Without {one} and {other}"),
            _ => format!("Without {}", first_few(left_out, 2)),
        };
        Some(Row::new(format!("DLC: {on} of {all}"), detail, act))
    }
}

impl Dlc<'_> {
    fn is_on(&self) -> bool {
        matches!(self.state, Ticked::On)
    }
}

/// The name of a DLC without that of its game, which only takes the room of what tells it from others.
pub(super) fn short_name(game: &Setup, title: &str) -> String {
    let rest = title.strip_prefix(game.title.as_str()).filter(|rest| !rest.starts_with(char::is_alphanumeric));
    let rest = rest.map(|rest| rest.trim_start_matches([':', '-', '–', '—', ' ']));
    readable(rest.filter(|rest| !rest.is_empty()).unwrap_or(title))
}

// ---- the language

/// The game's own. If it names none, a DLC may still need one.
fn languages<'a>(game: &'a Setup, addons: &'a [Setup]) -> Vec<&'a String> {
    if !game.languages.is_empty() {
        return game.languages.iter().collect();
    }
    let mut all = Vec::new();
    for code in addons.iter().flat_map(|addon| &addon.languages) {
        if !all.contains(&code) {
            all.push(code);
        }
    }
    all
}

/// GOG's code of the language that all is installed in.
fn language(game: &Setup, all: &[&String], view: &View) -> String {
    let picked = view.installers.picked(game).and_then(|picks| picks.language.as_ref());
    if let Some(code) = picked.filter(|code| all.contains(code)) {
        return code.clone();
    }
    let in_steam = view.language.as_deref().and_then(|name| in_language(all, name));
    let usual = in_steam.or_else(|| in_language(all, "english")).or(all.first().copied());
    usual.cloned().unwrap_or_default()
}

/// The code of the language that Steam has this name for, if there is one.
pub(super) fn in_language<'a>(all: &[&'a String], steam: &str) -> Option<&'a String> {
    all.iter().copied().find(|code| Language::coded(code).is_some_and(|known| known.steam == Some(steam)))
}

// ---- the ticks

/// Whether both say which build they are for, and it is the same.
fn is_same_build(game: &Setup, addon: &Setup) -> bool {
    game.build.is_some() && game.build == addon.build
}

/// What the ticks depend on, apart from the DLC themselves.
struct More<'a> {
    installers: &'a InstallsView,
    wants: &'a Wants,
    /// Whether there is another language to choose.
    has_languages: bool,
}

/// Of those that cannot go in together, the first one that is wanted goes in. The others wait until it is unticked.
fn ticked<'a>(game: &Setup, addons: &'a [Setup], fits: &[Fit], more: &More) -> Vec<Dlc<'a>> {
    let nothing_known = Fit::default();
    let fit = |at: usize| fits.get(at).unwrap_or(&nothing_known);
    let picks = more.installers.picked(game);
    let mut on: Vec<usize> = Vec::new();
    for (at, addon) in addons.iter().enumerate() {
        let is_wanted = picks.and_then(|picks| picks.dlc(addon)).unwrap_or(is_same_build(game, addon));
        if is_wanted && fit(at).why_not.is_none() && !fit(at).rivals.iter().any(|rival| on.contains(&rival.at)) {
            on.push(at);
        }
    }
    let named = |at: usize| addons.get(at).map(|addon| (addon, short_name(game, &addon.title)));
    let state = |at: usize, addon: &Setup| {
        if on.contains(&at) {
            return Ticked::On;
        }
        if let Some(why) = &fit(at).why_not {
            let can_change = more.has_languages && !addon.has_language(&more.wants.language);
            let advice = if can_change { " You can choose another language on the page of the game." } else { "" };
            return Ticked::Never(why.clone(), format!("{why}{advice}"));
        }
        let rival = fit(at).rivals.iter().find(|rival| on.contains(&rival.at));
        match rival.and_then(|rival| Some((named(rival.at)?, &rival.file))) {
            None => Ticked::Off,
            Some(((other, _), None)) => Ticked::Never(
                "The same DLC is ticked already.".into(),
                format!(
                    "There is more than one installer of this DLC, and only one can go in. Untick the other one first: \
                     {}{}.",
                    readable(&name(&other.exe)),
                    if other.version.is_empty() {
                        String::new()
                    } else {
                        format!(", version {}", start(&other.version, 30))
                    }
                ),
            ),
            Some(((_, other), Some(file))) => Ticked::Never(
                format!("It does not go together with {other}."),
                format!(
                    "Both it and {other} bring a file \"{file}\", but not the same one. Untick {other} to tick this one."
                ),
            ),
        }
    };
    let dlc = |(at, addon): (usize, &'a Setup)| Dlc {
        name: short_name(game, &addon.title),
        setup: Some(addon),
        state: state(at, addon),
        bytes: fit(at).bytes,
    };
    addons.iter().enumerate().map(dlc).collect()
}

/// What to know about a DLC that is not for the same build as the game. `None` if it is.
fn other_build(game: &Setup, addon: &Setup) -> Option<String> {
    if is_same_build(game, addon) {
        return None;
    }
    let (own, games) = (start(&addon.version, 14), start(&game.version, 14));
    Some(match (own.as_str(), games.as_str()) {
        ("", "") => "It may be for another build".into(),
        ("", games) => format!("It may be for another build than {games}"),
        (own, "") => format!("For version {own}, the game's is not known"),
        (own, games) if own != games => format!("For version {own}, the game is {games}"),
        _ if game.build.is_none() || addon.build.is_none() => format!("It may be for another build than {games}"),
        (own, _) => format!("For another build of version {own}"),
    })
}

// ---- the page

pub(super) fn sheet(choice: &Choice, view: &View) -> Option<Sheet> {
    if choice.dlc.is_empty() {
        return None;
    }
    let mut rows: Vec<Row> = choice.dlc.iter().map(|one| row(choice, one)).collect();
    rows.push(back("Back"));
    let mut text = format!("What is ticked goes into the folder of {} together with it.", readable(&choice.game.title));
    if let Some(folder) = folder(choice.game, view)
        && let Room::Enough(outlook) | Room::TooFull(outlook) = room(choice, folder, view)
    {
        text += &format!(
            "\n\nTogether they take {}. With something to spare, this needs {}, and {} are free.",
            size_in_words(outlook.bytes),
            size_in_words(outlook.needed),
            size_in_words(outlook.free)
        );
    }
    Some(page("Which DLC?", text, rows))
}

fn row(choice: &Choice, one: &Dlc) -> Row {
    let (detail, act) = match (&one.state, one.setup) {
        (Ticked::Never(short, whole), _) => {
            let note = Page::Note { title: format!("{} cannot go in", one.name), text: whole.clone() };
            (format!("Cannot go in. {short}"), Act::Open(note))
        }
        (_, None) => (String::new(), Act::Nothing),
        (_, Some(_)) if !choice.is_known => ("Looking at it".into(), Act::Nothing),
        (state, Some(setup)) => {
            let detail = other_build(choice.game, setup).unwrap_or_else(|| size_in_words(one.bytes));
            let is_on = matches!(state, Ticked::On);
            let detail = if is_on { detail } else { format!("Off. {detail}") };
            (detail, pick(choice.game, Pick::Dlc(setup.stamp.clone(), !is_on)))
        }
    };
    Row { chosen: Some(one.is_on() && choice.is_known), ..Row::new(one.name.clone(), detail, act) }
}
