//! What is on screen, and what each button does to it.

use crate::covers::{Loader, Picture, Request};
use crate::grid::{Grid, Step};
use crate::menu::{self, Act, Page, Sheet};
use crate::pad::Action;
use crate::session::{Ask, Entry, News, Session, State, View};
use crate::ui::{App, Row, Tile};
use machinecove_engine::art::painted;
use machinecove_engine::settings::Settings;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, VecModel};
use std::collections::HashSet;
use std::rc::Rc;

pub struct Window {
    app: slint::Weak<App>,
    session: Session,
    loader: Loader,
    view: View,
    /// Whether the first view has arrived.
    ready: bool,
    /// One for each tile, in the same order. A game keeps its tile as long as it exists.
    entries: Vec<Entry>,
    tiles: Rc<VecModel<Tile>>,
    /// Which tile is at each place in the grid.
    order: Vec<usize>,
    grid: Grid,
    /// The place the lamp is on.
    at: usize,
    column: usize,
    scroll: f32,
    asked: HashSet<String>,
    /// The open pages of the panel, each with its chosen row.
    pages: Vec<(Page, usize)>,
    sheet: Sheet,
    typing: Option<String>,
    looking: bool,
    busy: Option<String>,
}

impl Window {
    pub fn new(app: &App, session: Session, loader: Loader) -> Self {
        let tiles = Rc::new(VecModel::default());
        app.set_tiles(ModelRc::from(tiles.clone()));
        Self {
            app: app.as_weak(),
            session,
            loader,
            view: View::default(),
            ready: false,
            entries: Vec::new(),
            tiles,
            order: Vec::new(),
            grid: Grid::new(1280.0, 800.0, 0, 0),
            at: 0,
            column: 0,
            scroll: 0.0,
            asked: HashSet::new(),
            pages: Vec::new(),
            sheet: Sheet { title: String::new(), text: String::new(), rows: Vec::new() },
            typing: None,
            looking: false,
            busy: None,
        }
    }

    // ---- buttons

    pub fn act(&mut self, action: Action) {
        if self.busy.is_some() {
            return;
        }
        if self.typing.is_some() {
            match action {
                Action::Back | Action::Menu => self.stop_typing(),
                Action::Choose => {
                    if let Some(app) = self.app.upgrade() {
                        self.typed(&app.invoke_typed_text());
                    }
                }
                _ => {}
            }
            return;
        }
        if self.pages.is_empty() { self.act_on_grid(action) } else { self.act_on_sheet(action) }
    }

    fn act_on_grid(&mut self, action: Action) {
        match action {
            Action::Move(step) => {
                self.at = self.grid.go(self.at, &mut self.column, step);
                self.scroll = self.grid.reveal(self.at, self.scroll);
                self.refresh();
            }
            Action::Choose => match self.lit().cloned() {
                Some(entry) if entry.state.can_tick() => self.toggle(&entry),
                Some(entry) => self.open(Page::Game(entry.key)),
                None => self.open(Page::Browse(None)),
            },
            Action::Options => {
                if let Some(entry) = self.lit() {
                    let key = entry.key.clone();
                    self.open(Page::Game(key));
                }
            }
            Action::Add => {
                if self.ready {
                    self.open(Page::Confirm);
                }
            }
            Action::Menu => self.open(Page::Main),
            Action::Back => {}
        }
    }

    fn act_on_sheet(&mut self, action: Action) {
        let rows = self.sheet.rows.len();
        match action {
            Action::Move(step) => {
                let by = match step {
                    Step::Up => -1,
                    Step::Down => 1,
                    Step::PageUp => -6,
                    Step::PageDown => 6,
                    Step::Left | Step::Right => return,
                };
                let at = self.pages.last().map_or(0, |(_, at)| *at);
                self.point(at.saturating_add_signed(by).min(rows.saturating_sub(1)));
            }
            Action::Choose => self.choose(self.pages.last().map_or(0, |(_, at)| *at)),
            Action::Back => self.back(1),
            Action::Menu => self.back(usize::MAX),
            Action::Add | Action::Options => {}
        }
    }

    fn lit(&self) -> Option<&Entry> {
        self.entries.get(*self.order.get(self.at)?)
    }

    fn toggle(&mut self, entry: &Entry) {
        let Some(game) = &entry.game else { return };
        let settings = menu::choose(&self.view.settings, &game.place, |c| c.include = Some(!entry.ticked));
        // Shown at once; the worker's answer follows a moment later.
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == entry.key) {
            e.ticked = !entry.ticked;
        }
        self.save(settings);
        self.refresh();
    }

    fn save(&mut self, settings: Settings) {
        self.view.settings = settings.clone();
        self.session.ask(Ask::Choose(settings));
    }

    // ---- the panel

    pub fn open(&mut self, page: Page) {
        self.pages.push((page, 0));
        self.show_sheet();
    }

    pub fn back(&mut self, pages: usize) {
        self.stop_typing();
        self.pages.truncate(self.pages.len().saturating_sub(pages));
        self.show_sheet();
    }

    pub fn point(&mut self, row: usize) {
        if let Some((_, at)) = self.pages.last_mut() {
            *at = row;
        }
        if let Some(app) = self.app.upgrade() {
            app.set_row_at(row as i32);
        }
    }

    pub fn choose(&mut self, row: usize) {
        if self.busy.is_some() || self.typing.is_some() {
            return;
        }
        self.point(row);
        let Some(act) = self.sheet.rows.get(row).map(|r| r.act.clone()) else { return };
        match act {
            Act::Open(page) => self.open(page),
            Act::Back => self.back(1),
            Act::Save(settings, back) => {
                self.save(*settings);
                self.back(back);
            }
            Act::Do(errand) => {
                self.pages.clear();
                self.busy = Some("One moment".into());
                self.show_sheet();
                self.session.ask(Ask::Do(errand));
            }
            Act::Scan => {
                self.back(usize::MAX);
                self.session.ask(Ask::Scan);
            }
            Act::Update => {
                self.busy = Some("Looking for a new version".into());
                self.show_sheet();
                self.session.ask(Ask::Update);
            }
            Act::Install(id) => self.session.ask(Ask::Install(id)),
            Act::Type(key) => self.start_typing(key),
            Act::Quit => {
                let _ = slint::quit_event_loop();
            }
            Act::Nothing => {}
        }
    }

    fn start_typing(&mut self, key: String) {
        let Some(title) = self.entries.iter().find(|e| e.key == key).map(|e| e.title.clone()) else { return };
        self.typing = Some(key);
        self.show_sheet();
        if let Some(app) = self.app.upgrade() {
            app.invoke_start_typing(title.into());
        }
        if machinecove_engine::here::started_by_steam() {
            self.session.ask(Ask::Keyboard);
        }
    }

    fn stop_typing(&mut self) {
        if self.typing.take().is_some()
            && let Some(app) = self.app.upgrade()
        {
            app.set_typing(false);
            app.invoke_stop_typing();
        }
    }

    pub fn typed(&mut self, text: &str) {
        let Some(key) = self.typing.clone() else { return };
        let entry = self.entries.iter().find(|e| e.key == key);
        let settings = entry.and_then(|e| menu::renamed(e, &self.view.settings, text));
        self.back(1);
        if let Some(settings) = settings {
            self.save(settings);
        }
    }

    fn show_sheet(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        if let Some(text) = &self.busy {
            self.sheet = Sheet { title: text.clone(), text: String::new(), rows: Vec::new() };
        } else {
            // A page about a game that is gone closes by itself.
            while let Some((page, at)) = self.pages.last_mut() {
                if let Some(sheet) = menu::sheet(page, &self.view) {
                    *at = (*at).min(sheet.rows.len().saturating_sub(1));
                    self.sheet = sheet;
                    break;
                }
                self.pages.pop();
            }
        }
        let open = self.busy.is_some() || !self.pages.is_empty();
        app.set_sheet_open(open);
        app.set_busy(self.busy.is_some());
        app.set_typing(self.typing.is_some());
        // While it slides away it keeps its contents.
        if open {
            app.set_sheet_title(self.sheet.title.as_str().into());
            app.set_sheet_text(self.sheet.text.as_str().into());
            let rows = self.sheet.rows.iter().map(|r| Row {
                label: r.label.as_str().into(),
                detail: r.detail.as_str().into(),
                is_choice: r.chosen.is_some(),
                chosen: r.chosen == Some(true),
            });
            app.set_rows(ModelRc::new(VecModel::from(rows.collect::<Vec<_>>())));
            app.set_row_at(self.pages.last().map_or(0, |(_, at)| *at) as i32);
        }
    }

    // ---- what the worker says

    pub fn hear(&mut self, news: News) {
        match news {
            News::View(view) => self.take(*view),
            News::Looking(on) => {
                self.looking = on;
                self.refresh();
            }
            News::Busy(text) => {
                self.busy = text;
                self.show_sheet();
            }
            News::Note { title, text } => {
                self.busy = None;
                self.pages.clear();
                self.open(Page::Note { title, text });
            }
            News::Leave => {
                let _ = slint::quit_event_loop();
            }
        }
    }

    fn take(&mut self, mut view: View) {
        if self.ready {
            // This window is where choices are made, and there may be newer ones by now.
            view.settings = self.view.settings.clone();
        }
        let first = !std::mem::replace(&mut self.ready, true);
        let lit = self.lit().map(|e| e.key.clone());
        let new = std::mem::take(&mut view.entries);
        for i in (0..self.entries.len()).rev() {
            if !new.iter().any(|n| self.entries.get(i).is_some_and(|e| e.key == n.key)) {
                let gone = self.entries.remove(i);
                self.asked.remove(&gone.key);
                self.tiles.remove(i);
            }
        }
        self.order.clear();
        for entry in new {
            let at = match self.entries.iter().position(|e| e.key == entry.key) {
                Some(at) => at,
                None => {
                    self.entries.push(entry.clone());
                    self.tiles.push(Tile::default());
                    self.entries.len() - 1
                }
            };
            if let (Some(old), Some(tile)) = (self.entries.get_mut(at), self.tiles.row_data(at)) {
                if old.title != entry.title || tile.title.is_empty() {
                    self.tiles.set_row_data(at, painted_tile(&entry, tile));
                    self.asked.remove(&entry.key);
                } else if old.source != entry.source {
                    self.asked.remove(&entry.key);
                }
                *old = entry;
            }
            self.order.push(at);
        }
        view.entries = self.entries.clone();
        self.view = view;
        let place = |key: &String| self.order.iter().position(|i| self.entries.get(*i).is_some_and(|e| e.key == *key));
        self.at = lit.as_ref().and_then(place).unwrap_or(self.at.min(self.order.len().saturating_sub(1)));
        if first && self.view.settings.folders.is_empty() && self.pages.is_empty() {
            self.pages.push((Page::Browse(None), 0));
        }
        self.show_sheet();
        self.layout();
    }

    // ---- the grid

    pub fn resized(&mut self) {
        // Pictures were made for the old size.
        self.asked.clear();
        self.layout();
    }

    pub fn point_at_tile(&mut self, tile: usize) {
        let place = self.order.iter().position(|t| *t == tile).unwrap_or(0);
        if place == self.at {
            self.act(Action::Choose);
        } else {
            self.at = place;
            self.layout();
        }
    }

    pub fn wheel(&mut self, by: f32) {
        self.scroll = self.grid.clamp(self.scroll + by);
        self.refresh();
    }

    fn above(&self) -> usize {
        self.entries.iter().filter(|e| e.state.is_above()).count()
    }

    pub fn layout(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        let above = self.above();
        self.grid = Grid::new(app.get_units_wide(), app.get_units_high(), above, self.order.len());
        self.column = self.at.saturating_sub(if self.at < above { 0 } else { above }) % self.grid.columns;
        self.scroll = if self.order.is_empty() { 0.0 } else { self.grid.reveal(self.at, self.scroll) };
        self.refresh();
    }

    fn refresh(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        let pixels = |units: f32| (units * app.get_u() * app.window().scale_factor()).ceil() as u32;
        let size = (pixels(self.grid.cover.0), pixels(self.grid.cover.1));
        for (place, i) in self.order.iter().enumerate() {
            let (Some(entry), Some(mut tile)) = (self.entries.get(*i), self.tiles.row_data(*i)) else { continue };
            let before = tile.clone();
            (tile.x, tile.y) = self.grid.position(place);
            tile.can_tick = entry.state.can_tick();
            tile.ticked = entry.ticked;
            tile.dim =
                (tile.can_tick || entry.state == State::Managed) && !entry.ticked || entry.state == State::NotReady;
            tile.near = self.grid.is_near(place, self.scroll);
            if tile.near && self.asked.insert(entry.key.clone()) {
                self.loader.ask(Request { key: entry.key.clone(), source: entry.source.clone(), size });
            } else if !tile.near && self.asked.remove(&entry.key) {
                (tile.art, tile.has_art) = (Image::default(), false);
            }
            if tile != before {
                self.tiles.set_row_data(*i, tile);
            }
        }
        app.set_cover_width(self.grid.cover.0);
        app.set_cover_height(self.grid.cover.1);
        app.set_waterline(self.grid.waterline);
        app.set_content_height(self.grid.height);
        app.set_scroll(self.scroll);
        app.set_at(self.order.get(self.at).map_or(0, |i| *i as i32));
        self.words(&app);
    }

    fn words(&self, app: &App) {
        let waiting = self.entries.iter().filter(|e| e.state == State::Waiting).count();
        let unready = self.entries.iter().filter(|e| e.state == State::NotReady).count();
        let no_folders = self.ready && self.view.settings.folders.is_empty();
        let headline = match waiting {
            _ if self.looking || !self.ready => "Looking through your folders".to_string(),
            _ if no_folders => "Welcome to MachineCove".into(),
            0 if unready == 1 => "1 game is not ready yet".into(),
            0 if unready > 1 => format!("{unready} games are not ready yet"),
            0 => "All games added".into(),
            1 => "1 new game".into(),
            n => format!("{n} new games"),
        };
        app.set_headline(headline.into());
        app.set_empty_above(self.ready && !self.looking && self.above() == 0);
        app.set_rest(
            if no_folders {
                "Open the menu and choose the folder that holds your games."
            } else {
                "Nothing is waiting. Copy a game into your folder and it shows up here."
            }
            .into(),
        );
        app.set_go(go(&self.view, &self.entries).into());
        let lit = self.lit();
        app.set_name(lit.map_or("", |e| &e.title).into());
        app.set_about(lit.map_or("", |e| &e.about).into());
        app.set_choose_does(
            match lit {
                Some(e) if e.state.can_tick() && e.ticked => "Leave out",
                Some(e) if e.state.can_tick() => "Include",
                _ => "",
            }
            .into(),
        );
        app.set_has_options(lit.is_some());
    }

    pub fn show_cover(&mut self, request: &Request, picture: Option<Picture>) {
        // It may have scrolled away or changed while loading.
        let Some(at) = self.entries.iter().position(|e| e.key == request.key && e.source == request.source) else {
            return;
        };
        if let (Some(picture), Some(mut tile)) = (picture, self.tiles.row_data(at))
            && self.asked.contains(&request.key)
        {
            (tile.art, tile.has_art) = (Image::from_rgba8(picture), true);
            self.tiles.set_row_data(at, tile);
        }
    }
}

/// The words on the big button. Ticks count at once, before the worker has caught up.
fn go(view: &View, entries: &[Entry]) -> String {
    let adds = entries.iter().filter(|e| e.state.can_tick() && e.ticked).count();
    let others = view.changes.len().saturating_sub(view.adds);
    let games = |n| if n == 1 { "1 game".to_string() } else { format!("{n} games") };
    let changes = if others == 1 { "1 change".to_string() } else { format!("{others} changes") };
    match (adds, others) {
        (0, 0) if view.covers == 1 => "Add 1 missing cover".into(),
        (0, 0) if view.covers > 1 => format!("Add {} missing covers", view.covers),
        (0, 0) => String::new(),
        (_, 0) => format!("Add {} to Steam", games(adds)),
        (0, _) => format!("Make {changes} in Steam"),
        _ => format!("Add {}, make {changes}", games(adds)),
    }
}

fn painted_tile(entry: &Entry, tile: Tile) -> Tile {
    let hull = painted::hull(&entry.title);
    let colour = |c: u32| Color::from_argb_encoded(0xff00_0000 | c);
    Tile {
        title: entry.title.as_str().into(),
        paint: colour(hull.paint),
        band: colour(hull.band),
        ink: colour(hull.ink),
        size: lettering(&entry.title),
        art: Image::default(),
        has_art: false,
        ..tile
    }
}

/// The largest lettering at which the longest word still fits on a line and the title on the hull.
fn lettering(title: &str) -> f32 {
    let wide = |s: &str| s.chars().map(|c| if c.is_ascii() { 0.5 } else { 1.0 }).sum::<f32>().max(0.5);
    let longest = title.split_whitespace().map(wide).fold(0.5, f32::max);
    let by_word = 142.0 / longest;
    let by_area = (142.0 * 170.0 / (wide(title) * 1.35)).sqrt();
    by_word.min(by_area).clamp(17.0, 42.0)
}
