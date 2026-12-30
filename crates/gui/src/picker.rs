//! The pages that show pictures to choose from: what is on them, where it goes, and where the lamp moves.
//! No drawing and no waiting here. Works in units, like the grid.

use crate::covers::Source;
use crate::finder::{Find, Found, Grids};
use crate::grid::Step;
use crate::menu::Page;
use crate::session::{Wear, name};
use machinecove_engine::art::griddb::Which;
use machinecove_engine::art::{Look, Match, Pick};
use std::path::PathBuf;

/// Everything above and below the pictures.
pub const AROUND: f32 = 234.0;
pub const COVER: (f32, f32) = (151.0, 226.0);
pub const CARD: (f32, f32) = (318.0, 62.0);
const GAP: f32 = 16.0;
const EDGE: f32 = 9.0;
const HEADING: f32 = 42.0;
const CAPTION: f32 = 30.0;
const BETWEEN: f32 = 24.0;

/// What A does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Does {
    Wear(Wear),
    /// Opens these pages, the last one on top.
    Open(Vec<Page>),
    Back,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub label: String,
    pub detail: String,
    /// Where its picture comes from. A card has none.
    pub art: Source,
    /// A larger version of it, if there is one.
    pub large: Option<Source>,
    /// Show this title painted until, or instead of, a picture.
    pub painted: Option<String>,
    pub chosen: bool,
    pub does: Does,
}

impl Item {
    fn card(label: impl Into<String>, detail: impl Into<String>, does: Does) -> Self {
        Self {
            label: label.into(),
            detail: detail.into(),
            art: Source::None,
            large: None,
            painted: None,
            chosen: false,
            does,
        }
    }

    fn picture(label: impl Into<String>, detail: impl Into<String>, art: Source, wear: Wear) -> Self {
        Self { art, ..Self::card(label, detail, Does::Wear(wear)) }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Section {
    pub heading: String,
    /// Next to the heading: that it is still looking, or why there is nothing.
    pub note: String,
    pub cards: bool,
    pub captions: bool,
    pub items: Vec<Item>,
}

impl Section {
    fn covers(heading: &str, captions: bool, items: Vec<Item>) -> Self {
        Self { heading: heading.into(), captions, items, ..Self::default() }
    }

    fn cards(heading: &str, items: Vec<Item>) -> Self {
        Self { heading: heading.into(), cards: true, items, ..Self::default() }
    }

    fn size(&self) -> (f32, f32) {
        if self.cards { CARD } else { COVER }
    }

    fn columns(&self) -> usize {
        if self.cards { 2 } else { 4 }
    }

    fn row(&self) -> f32 {
        self.size().1 + GAP + if self.captions { CAPTION } else { 0.0 }
    }

    /// From its first row to the end of its last.
    fn height(&self) -> f32 {
        self.items.len().div_ceil(self.columns()) as f32 * self.row()
    }

    fn above(&self) -> f32 {
        if self.heading.is_empty() { 0.0 } else { HEADING }
    }
}

/// The game a page is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct About {
    pub key: String,
    pub title: String,
    pub look: Look,
    /// What the main grid shows for it.
    pub now: Source,
    pub last_folder: Option<PathBuf>,
}

#[derive(Debug)]
pub struct Picker {
    pub page: Page,
    pub ticket: u64,
    pub heading: String,
    pub message: String,
    pub sections: Vec<Section>,
    pub at: usize,
    pub scroll: f32,
    about: About,
    /// The middle of the place last chosen sideways, so that passing a short row does not lose it.
    column: f32,
    view: f32,
    /// The covers that come after the ones shown.
    more: Option<(Which, u32)>,
    /// Whether the user has moved the lamp, so that it no longer jumps to the item in use.
    moved: bool,
    /// The user set this cover in Steam.
    theirs: bool,
}

impl Picker {
    pub fn new(page: Page, about: About, ticket: u64, units_high: f32) -> Self {
        let mut picker = Self {
            heading: format!("Cover for {}", about.title),
            page,
            ticket,
            message: String::new(),
            sections: Vec::new(),
            at: 0,
            scroll: 0.0,
            about,
            column: EDGE + COVER.0 / 2.0,
            view: 1.0,
            more: None,
            moved: false,
            theirs: false,
        };
        picker.sections = picker.start();
        picker.resize(units_high);
        picker.light_chosen();
        picker
    }

    fn light_chosen(&mut self) {
        let chosen = self.items().position(|i| i.chosen);
        self.at = chosen.unwrap_or(0);
        self.settle();
        self.column = self.middle(self.at);
    }

    pub fn is_picture_page(page: &Page) -> bool {
        matches!(page, Page::Cover(_) | Page::CoverFiles(..) | Page::CoverGame(..) | Page::CoverGrids(..))
    }

    fn start(&mut self) -> Vec<Section> {
        let looking = |heading: &str| Section { note: "Looking".into(), ..Section::covers(heading, false, vec![]) };
        match self.page.clone() {
            Page::Cover(key) => {
                let mut files = vec![Page::CoverFiles(key.clone(), None)];
                files.extend(self.about.last_folder.clone().map(|f| Page::CoverFiles(key.clone(), Some(f))));
                let cards = vec![
                    Item::card("Choose a file", "From this machine", Does::Open(files)),
                    Item::card("Wrong game?", "Pick another one", Does::Open(vec![Page::CoverGame(key, None)])),
                ];
                vec![Section::covers("", true, self.usual()), Section::cards("", cards), looking("SteamGridDB")]
            }
            Page::CoverFiles(_, at) => {
                self.heading = at.as_ref().map_or_else(|| "Where is the picture?".into(), |p| name(p));
                self.message = at.map_or_else(String::new, |p| p.display().to_string());
                vec![looking("")]
            }
            Page::CoverGame(_, term) => {
                self.heading = "Which game is it?".into();
                self.message = "MachineCove then takes all its pictures from that one.".into();
                let term = term.unwrap_or_else(|| self.about.title.clone());
                vec![looking(&format!("Steam's store, for \"{term}\"")), self.other_games()]
            }
            Page::CoverGrids(_, _, game) => {
                self.heading = game;
                vec![looking("SteamGridDB")]
            }
            _ => vec![],
        }
    }

    /// The game's key.
    pub fn key(&self) -> &str {
        &self.about.key
    }

    /// What has to be looked up for this page.
    pub fn question(&self) -> Option<Find> {
        let About { title, look, now, .. } = &self.about;
        let now = if let Source::File(file, _) = now { Some(file.clone()) } else { None };
        Some(match &self.page {
            Page::Cover(_) => Find::Cover { title: title.clone(), store: look.store.unwrap_or_default(), now },
            Page::CoverFiles(_, at) => Find::Files(at.clone()),
            Page::CoverGame(_, term) => Find::Games(term.clone().unwrap_or_else(|| title.clone())),
            Page::CoverGrids(_, id, _) => Find::Grids { which: Which::Own(*id), page: 0 },
            _ => return None,
        })
    }

    /// The covers that are always there.
    fn usual(&self) -> Vec<Item> {
        let About { title, look, .. } = &self.about;
        let picked = matches!(look.cover, Some(Pick::Picked(_)));
        let automatic = Look { cover: None, ..look.clone() };
        let store = match look.store.unwrap_or_default() {
            Match::Automatic => "From Steam's store, or painted if it has none",
            Match::App(_) => "From the store game you chose",
            Match::Nothing => "Painted, because you said it is not in the store",
        };
        let art = Source::Game { title: title.clone(), look: automatic };
        let mut items = vec![
            Item {
                chosen: matches!(look.cover, None | Some(Pick::Automatic)),
                painted: Some(title.clone()),
                ..Item::picture("Automatic", store, art, Wear::Automatic)
            },
            Item {
                chosen: look.cover == Some(Pick::Painted),
                painted: Some(title.clone()),
                ..Item::picture("Painted", "Made by MachineCove", Source::None, Wear::Painted)
            },
        ];
        for item in items.iter_mut().filter(|i| i.chosen) {
            item.does = Does::Back;
        }
        if picked {
            let art = Source::Game { title: title.clone(), look: look.clone() };
            items.push(Item {
                chosen: true,
                does: Does::Back,
                ..Item::picture("Your pick", "In use now", art, Wear::Automatic)
            });
        }
        items
    }

    fn other_games(&self) -> Section {
        let store = self.about.look.store.unwrap_or_default();
        let wear = |label: &str, detail: &str, game: Match| Item {
            chosen: store == game,
            ..Item::card(label, detail, Does::Wear(Wear::Store(game)))
        };
        let search = Does::Open(vec![Page::CoverSearch(self.about.key.clone())]);
        Section::cards(
            "Or",
            vec![
                Item::card("Search another name", "", search),
                wear("None of these", "Paints a cover", Match::Nothing),
                wear("Let MachineCove decide", "By the title", Match::Automatic),
            ],
        )
    }

    /// What the finder brought. Returns whether it was for this page.
    pub fn hear(&mut self, ticket: u64, found: Found) -> bool {
        if ticket != self.ticket || self.theirs {
            return false;
        }
        let key = self.about.key.clone();
        match found {
            Found::Standing { theirs: true, .. } => {
                self.message = "You set this cover in Steam, so MachineCove leaves it alone. \
                                Clear it in Steam first if you want to pick one here."
                    .into();
                let now = self.about.now.clone();
                let theirs = Item {
                    chosen: true,
                    does: Does::Back,
                    ..Item::picture("Yours", "Set in Steam", now, Wear::Automatic)
                };
                self.sections = vec![Section::covers("", true, vec![theirs])];
                (self.at, self.more, self.theirs) = (0, None, true);
            }
            Found::NewKey => {}
            Found::Standing { pick, .. } => {
                // A game whose folder moved still has its pick, though the settings do not know it.
                if self.about.look.cover.is_none() && pick.is_some() {
                    self.about.look.cover = pick;
                    let usual = self.usual();
                    let before = self.sections.first().map_or(0, |s| s.items.len());
                    if self.at >= before {
                        self.at += usual.len() - before;
                    }
                    if let Some(first) = self.sections.first_mut() {
                        first.items = usual;
                    }
                    if !self.moved {
                        self.light_chosen();
                    }
                }
            }
            Found::Grids(grids) => {
                let Some(section) = self.sections.last_mut() else { return true };
                section.note.clear();
                match grids {
                    Grids::Covers { which, page, covers, more } => {
                        section.items.extend(covers.into_iter().map(|c| {
                            let by = if c.by.is_empty() { String::new() } else { format!("Made by {}", c.by) };
                            let wear = Wear::Web(c.url.clone());
                            Item {
                                large: Some(Source::Web(c.url)),
                                ..Item::picture("From SteamGridDB", by, Source::Web(c.thumb), wear)
                            }
                        }));
                        self.more = more.then_some((which, page + 1));
                        if section.items.is_empty() {
                            section.note = "Has no covers for this game".into();
                        }
                    }
                    Grids::NoKey(why) => {
                        let card = Item::card("Add your key", "It is free", Does::Open(vec![Page::Key]));
                        *section = Section { note: why, ..Section::cards("SteamGridDB", vec![card]) };
                    }
                    Grids::Refused => {
                        let card = Item::card("Add a new key", "", Does::Open(vec![Page::Key]));
                        *section = Section {
                            note: "Your key no longer works".into(),
                            ..Section::cards("SteamGridDB", vec![card])
                        };
                    }
                    Grids::Unclear => section.note = "Does not know this title. Try \"Wrong game?\"".into(),
                    Grids::Failed(why) => {
                        section.note = why;
                        self.more = None;
                    }
                }
            }
            Found::Store(found) => {
                let chosen = self.about.look.store.unwrap_or_default();
                let Some(section) = self.sections.first_mut() else { return true };
                section.note.clear();
                match found {
                    Ok(found) => {
                        let games = found.games.into_iter().filter_map(|g| {
                            let (art, game) = (Source::Web(g.cover?), Match::App(g.app_id));
                            let automatic = chosen == Match::Automatic && found.automatic == Some(g.app_id);
                            let detail = if automatic { "MachineCove chose this one" } else { "From Steam's store" };
                            let chosen = automatic || chosen == game;
                            Some(Item { chosen, ..Item::picture(g.name, detail, art, Wear::Store(game)) })
                        });
                        section.items = games.collect();
                        section.captions = true;
                        if section.items.is_empty() {
                            section.note = "Nothing by this name".into();
                        }
                    }
                    Err(why) => section.note = why,
                }
                self.at += self.sections.first().map_or(0, |s| s.items.len());
                if !self.moved {
                    self.light_chosen();
                }
            }
            Found::GridGames(games) => {
                let open = |g: &machinecove_engine::art::griddb::Game| {
                    Does::Open(vec![Page::CoverGrids(key.clone(), g.id, g.name.clone())])
                };
                let cards: Vec<Item> = games.iter().map(|g| Item::card(&g.name, "", open(g))).collect();
                if !cards.is_empty() {
                    self.sections.push(Section::cards("SteamGridDB, for the cover only", cards));
                }
            }
            Found::Files { folders, pictures, note } => {
                let cards = folders.into_iter().map(|(label, path)| {
                    Item::card(label, "", Does::Open(vec![Page::CoverFiles(key.clone(), Some(path))]))
                });
                let covers = pictures.into_iter().map(|p| {
                    Item::picture(
                        name(&p),
                        "The middle is used if the shape is different",
                        Source::Local(p.clone()),
                        Wear::File(p),
                    )
                });
                self.sections = vec![
                    Section::covers("", true, covers.collect()),
                    Section::cards(if note.is_empty() { "Folders" } else { "" }, cards.collect()),
                ];
                self.sections.retain(|s| !s.items.is_empty());
                if self.sections.is_empty() || !note.is_empty() {
                    let note = if note.is_empty() { "There are no pictures here".into() } else { note };
                    self.sections.push(Section { heading: " ".into(), note, ..Section::default() });
                }
                self.at = 0;
            }
        }
        self.settle();
        true
    }

    /// The next covers to ask for, once the lamp comes near the end.
    pub fn wants_more(&mut self) -> Option<(Which, u32)> {
        let near = self.at + 8 >= self.items().count();
        near.then(|| self.more.take()).flatten()
    }

    // ---- places

    pub fn items(&self) -> impl Iterator<Item = &Item> {
        self.sections.iter().flat_map(|s| &s.items)
    }

    pub fn lit(&self) -> Option<&Item> {
        self.items().nth(self.at)
    }

    /// Where each section's first row starts.
    fn tops(&self) -> impl Iterator<Item = (&Section, f32)> {
        let mut y = EDGE;
        self.sections.iter().map(move |s| {
            let top = y + s.above();
            y = top + s.height() + if s.height() + s.above() > 0.0 { BETWEEN - GAP } else { 0.0 };
            (s, top)
        })
    }

    /// Each heading with its note and height.
    pub fn headings(&self) -> Vec<(&str, &str, f32)> {
        let shown = self.tops().filter(|(s, _)| !s.heading.is_empty());
        shown.map(|(s, top)| (s.heading.as_str(), s.note.as_str(), top - HEADING)).collect()
    }

    /// Left, top, width and height of every item.
    pub fn places(&self) -> Vec<(f32, f32, f32, f32)> {
        let mut all = Vec::new();
        for (s, top) in self.tops() {
            let (w, h) = s.size();
            all.extend((0..s.items.len()).map(|i| {
                let (row, column) = (i / s.columns(), i % s.columns());
                (EDGE + column as f32 * (w + GAP), top + row as f32 * s.row(), w, h)
            }));
        }
        all
    }

    fn middle(&self, item: usize) -> f32 {
        self.places().get(item).map_or(0.0, |(x, _, w, _)| x + w / 2.0)
    }

    pub fn height(&self) -> f32 {
        self.tops().last().map_or(0.0, |(s, top)| top + s.height()) + EDGE
    }

    pub fn resize(&mut self, units_high: f32) {
        self.view = (units_high - AROUND).max(1.0);
        self.settle();
    }

    pub fn point(&mut self, item: usize) {
        self.moved = true;
        self.at = item;
        self.settle();
        self.column = self.middle(self.at);
    }

    pub fn wheel(&mut self, by: f32) {
        self.scroll = (self.scroll + by).clamp(0.0, (self.height() - self.view).max(0.0));
    }

    /// Brings the lamp's place on screen, with the heading if it is right under one.
    fn settle(&mut self) {
        self.at = self.at.min(self.items().count().saturating_sub(1));
        let places = self.places();
        let Some((_, y, _, h)) = places.get(self.at).copied() else { return self.scroll = 0.0 };
        let first = self.tops().any(|(s, top)| top == y && !s.heading.is_empty());
        let above = if places.first().is_some_and(|p| p.1 == y) {
            y
        } else if first {
            HEADING + 4.0
        } else {
            EDGE + 2.0
        };
        let below = if self.captioned(self.at) { CAPTION } else { 0.0 };
        self.scroll = self.scroll.max(y + h + below + EDGE + 2.0 - self.view).min(y - above);
        self.wheel(0.0);
    }

    pub fn captioned(&self, item: usize) -> bool {
        let captions = self.sections.iter().flat_map(|s| s.items.iter().map(|_| s.captions));
        captions.into_iter().nth(item).unwrap_or(false)
    }

    pub fn go(&mut self, step: Step) {
        self.moved = true;
        let places = self.places();
        let Some((_, y, ..)) = places.get(self.at).copied() else { return };
        let row_of = |i: usize| places.get(i).map(|p| p.1);
        match step {
            Step::Left => {
                if let Some(to) = self.at.checked_sub(1).filter(|i| row_of(*i) == Some(y)) {
                    self.at = to;
                }
                self.column = self.middle(self.at);
            }
            Step::Right => {
                if row_of(self.at + 1) == Some(y) {
                    self.at += 1;
                }
                self.column = self.middle(self.at);
            }
            Step::Up | Step::Down | Step::PageUp | Step::PageDown => {
                let mut rows: Vec<f32> = places.iter().map(|p| p.1).collect();
                rows.dedup();
                let now = rows.iter().position(|r| *r == y).unwrap_or(0);
                let to = match step {
                    Step::Up => now.saturating_sub(1),
                    Step::Down => now + 1,
                    Step::PageUp => {
                        rows.iter().position(|r| *r >= y - self.view).unwrap_or(0).min(now.saturating_sub(1))
                    }
                    _ => rows.iter().rposition(|r| *r <= y + self.view).unwrap_or(now).max(now + 1),
                };
                let Some(row) = rows.get(to.min(rows.len() - 1)) else { return };
                let off = |i: &usize| places.get(*i).map_or(f32::MAX, |(x, _, w, _)| (x + w / 2.0 - self.column).abs());
                let inside = (0..places.len()).filter(|i| row_of(*i) == Some(*row));
                self.at = inside.min_by(|a, b| off(a).total_cmp(&off(b))).unwrap_or(self.at);
            }
        }
        self.settle();
    }

    /// Whether an item is on screen or within a screen of it, so its picture is worth holding.
    pub fn is_near(&self, (_, y, _, h): (f32, f32, f32, f32)) -> bool {
        y + h > self.scroll - self.view && y < self.scroll + 2.0 * self.view
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use machinecove_engine::art::griddb::Cover;
    use machinecove_engine::art::store;

    const KEY: &str = "/games/Ox";

    fn picker(page: Page, look: Look) -> Picker {
        let about = About {
            key: KEY.into(),
            title: "Ox".into(),
            look,
            now: Source::None,
            last_folder: Some("/pictures".into()),
        };
        Picker::new(page, about, 7, 800.0)
    }

    fn covers(count: usize, more: bool) -> Found {
        let cover = |i| Cover { url: format!("u{i}"), thumb: format!("t{i}"), by: "Ann".into() };
        Found::Grids(Grids::Covers { which: Which::Steam(5), page: 0, covers: (0..count).map(cover).collect(), more })
    }

    fn labels(p: &Picker) -> Vec<&str> {
        p.items().map(|i| i.label.as_str()).collect()
    }

    fn walk(p: &mut Picker, steps: &[Step]) -> usize {
        for s in steps {
            p.go(*s);
        }
        p.at
    }

    #[test]
    fn every_way_to_a_cover_is_on_the_page() {
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        assert_eq!(labels(&p), ["Automatic", "Painted", "Choose a file", "Wrong game?"]);
        assert!(p.lit().unwrap().chosen, "it opens at the one in use");
        assert!(p.hear(7, covers(3, false)));
        assert_eq!(p.items().nth(4).unwrap().does, Does::Wear(Wear::Web("u0".into())));
        assert_eq!(p.items().nth(4).unwrap().art, Source::Web("t0".into()));
        let files = Does::Open(vec![
            Page::CoverFiles(KEY.into(), None),
            Page::CoverFiles(KEY.into(), Some("/pictures".into())),
        ]);
        assert_eq!(p.items().nth(2).unwrap().does, files, "the folder used last, with the others one step back");
    }

    #[test]
    fn a_pick_is_shown_and_ticked() {
        let look = Look { cover: Some(Pick::Picked("a.jpg".into())), store: None };
        let p = picker(Page::Cover(KEY.into()), look.clone());
        assert_eq!((labels(&p)[2], p.at, p.lit().unwrap().does.clone()), ("Your pick", 2, Does::Back));
        assert_eq!(p.items().filter(|i| i.chosen).count(), 1);
        // Known only from what was placed.
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        p.hear(7, Found::Standing { theirs: false, pick: look.cover });
        assert_eq!((labels(&p)[2], p.at), ("Your pick", 2));
    }

    #[test]
    fn a_cover_set_in_steam_offers_nothing_that_would_replace_it() {
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        p.hear(7, Found::Standing { theirs: true, pick: None });
        // Covers that were already on their way do not bring the choice back.
        p.hear(7, covers(3, true));
        assert!(p.items().all(|i| i.does == Does::Back), "{:?}", labels(&p));
        assert!(p.message.contains("Clear it in Steam first") && p.wants_more().is_none());
    }

    #[test]
    fn late_answers_for_another_page_are_ignored() {
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        assert!(!p.hear(6, covers(3, true)));
        assert_eq!(p.items().count(), 4);
    }

    #[test]
    fn without_a_key_or_internet_the_page_says_so_and_still_works() {
        for (grids, words, cards) in [
            (Grids::NoKey("Needs a key".into()), "Needs a key", 5),
            (Grids::Refused, "Your key no longer works", 5),
            (Grids::Failed("No internet".into()), "No internet", 4),
            (Grids::Unclear, "Does not know this title. Try \"Wrong game?\"", 4),
        ] {
            let mut p = picker(Page::Cover(KEY.into()), Look::default());
            p.hear(7, Found::Grids(grids));
            assert_eq!((p.headings()[0].1, p.items().count()), (words, cards));
        }
    }

    #[test]
    fn more_covers_are_fetched_once_near_the_end() {
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        p.hear(7, covers(50, true));
        assert_eq!(p.wants_more(), None);
        walk(&mut p, &[Step::PageDown; 12]);
        assert_eq!(p.wants_more(), Some((Which::Steam(5), 1)));
        assert_eq!(p.wants_more(), None, "asked once");
        let at = p.at;
        p.hear(7, covers(50, false));
        assert_eq!((p.at, p.items().count()), (at, 104));
    }

    #[test]
    fn games_in_the_store_can_be_chosen_with_the_current_one_ticked() {
        let game = |id, name: &str| store::Game { app_id: id, name: name.into(), cover: Some(format!("c{id}")) };
        let found = store::Found { games: vec![game(1, "Ox"), game(2, "Oxen")], automatic: Some(1) };
        for (store, ticked) in [(None, "Ox"), (Some(Match::App(2)), "Oxen"), (Some(Match::Nothing), "None of these")] {
            let mut p = picker(Page::CoverGame(KEY.into(), None), Look { store, cover: None });
            p.hear(7, Found::Store(Ok(found.clone())));
            let chosen: Vec<_> = p.items().filter(|i| i.chosen).map(|i| i.label.as_str()).collect();
            assert!(chosen.contains(&ticked), "{chosen:?}");
            assert_eq!(p.items().nth(1).unwrap().does, Does::Wear(Wear::Store(Match::App(2))));
            assert!(labels(&p).contains(&"Search another name"));
        }
        let mut p = picker(Page::CoverGame(KEY.into(), None), Look::default());
        p.hear(7, Found::Store(Err("No internet".into())));
        assert_eq!((p.headings()[0].1, p.items().count()), ("No internet", 3));
    }

    #[test]
    fn files_come_as_pictures_and_folders_as_cards() {
        let mut p = picker(Page::CoverFiles(KEY.into(), Some("/a".into())), Look::default());
        let (folders, pictures) = (vec![("b".to_string(), "/a/b".into())], vec!["/a/x.png".into()]);
        p.hear(7, Found::Files { folders, pictures, note: String::new() });
        assert_eq!(labels(&p), ["x.png", "b"]);
        assert_eq!(p.items().next().unwrap().does, Does::Wear(Wear::File("/a/x.png".into())));
        p.hear(7, Found::Files { folders: vec![], pictures: vec![], note: String::new() });
        assert_eq!((p.headings()[0].1, p.lit()), ("There are no pictures here", None));
        assert_eq!(walk(&mut p, &[Step::Down, Step::Right, Step::PageUp]), 0);
    }

    #[test]
    fn the_lamp_moves_between_covers_and_cards_and_keeps_its_column() {
        let mut p = picker(Page::Cover(KEY.into()), Look::default());
        p.hear(7, covers(6, false));
        // Two covers, two wide cards, then rows of four.
        assert_eq!(walk(&mut p, &[Step::Right]), 1);
        assert_eq!(walk(&mut p, &[Step::Right]), 1, "right stays in the row");
        assert_eq!(walk(&mut p, &[Step::Down]), 2);
        assert_eq!(walk(&mut p, &[Step::Down]), 5, "back in the second column");
        assert_eq!(walk(&mut p, &[Step::Right, Step::Right, Step::Down]), 9, "a short last row is reachable");
        assert_eq!(walk(&mut p, &[Step::Up]), 7);
        assert_eq!(walk(&mut p, &[Step::PageUp, Step::PageUp, Step::PageUp, Step::Left, Step::Left]), 0);
        assert_eq!(walk(&mut p, &[Step::Up, Step::Left]), 0);
    }

    #[test]
    fn every_item_can_be_reached_and_is_fully_visible_when_it_is() {
        for high in [800.0, 960.0] {
            for count in [0, 1, 5, 50] {
                let mut p = picker(Page::Cover(KEY.into()), Look::default());
                p.resize(high);
                p.hear(7, covers(count, false));
                let total = p.items().count();
                let mut seen = vec![false; total];
                for _ in 0..total + 2 {
                    for step in [Step::Right; 5].iter().chain(&[Step::Left; 5]).chain(&[Step::Down]) {
                        seen[p.at] = true;
                        let place = p.places()[p.at];
                        let end = place.1 + place.3 + if p.captioned(p.at) { CAPTION } else { 0.0 };
                        assert!(place.1 >= p.scroll && end <= p.scroll + p.view + 0.1, "{} of {total}", p.at);
                        assert!(p.is_near(place));
                        p.go(*step);
                    }
                }
                assert!(seen.iter().all(|s| *s), "{count}");
            }
        }
    }
}
