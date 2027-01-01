//! What is on screen, and what each button does to it.

use crate::covers::{Loader, Picture, Request, Source, Target};
use crate::finder::{Find, Finder, Found};
use crate::grid::{Grid, Step};
use crate::installs::{self, Do as InstallsDo, InstallsAsk, InstallsNews, InstallsPage, Pick};
use crate::intro::{self, Stop};
use crate::menu::{self, Act, Mark, Page, Sheet};
use crate::pad::Action;
use crate::picker::{About, Does, Picker};
use crate::saves::{self, Do, SavesAsk, SavesNews, SavesPage};
use crate::session::{Ask, CANCELLING, Ending, Entry, News, Session, State, View, Wait};
use crate::sound::{Moment, Sounds};
use crate::ui::{App, Heading, Pic, Row, Tile};
use machinecove_engine::art::painted;
use machinecove_engine::settings::Settings;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Timer, VecModel};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// How long the lamp rests on a picture before a larger version is worth fetching.
const REST: Duration = Duration::from_millis(300);
/// The large picture next to the choices, in units.
const LARGE: (f32, f32) = (280.0, 420.0);

/// How long the window stays for the clean-up after an install was cancelled by closing it. If this is not enough, it
/// goes on when MachineCove opens again.
const CLEAN_UP: Duration = Duration::from_secs(10);

/// What is typed, by the game it is for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typing {
    Title(String),
    Launch(String),
    Search(String),
}

pub struct Window {
    app: slint::Weak<App>,
    session: Session,
    loader: Loader,
    /// For the picture pages, so that they and the grid do not wait for each other.
    picker_loader: Loader,
    finder: Finder,
    sounds: Sounds,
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
    /// What each open page last looked like, to find the row again that the lamp was on.
    seen: Vec<(Page, Sheet)>,
    typing: Option<Typing>,
    looking: bool,
    /// The view does not yet show what is in the folders.
    behind: bool,
    busy: Option<Wait>,
    /// The title of the game that is being installed right now.
    installing: Option<String>,
    /// The user wants the window closed as soon as the install is cancelled and cleared up.
    is_closing: bool,
    is_over: bool,
    /// The open picture pages.
    pickers: Vec<Picker>,
    tickets: u64,
    /// What is drawn of the picture page on top, and which of its pictures are on their way or there.
    pics: Rc<VecModel<Pic>>,
    drawn: u64,
    pics_asked: HashMap<usize, Arc<AtomicBool>>,
    /// The item shown large, and whether its large picture is still wanted.
    large: Option<(usize, Arc<AtomicBool>)>,
}

impl Window {
    pub fn new(
        app: slint::Weak<App>,
        session: Session,
        settings: Settings,
        loader: Loader,
        picker_loader: Loader,
        finder: Finder,
        sounds: Sounds,
    ) -> Self {
        let (tiles, pics) = (Rc::new(VecModel::default()), Rc::new(VecModel::default()));
        if let Some(app) = app.upgrade() {
            app.set_tiles(ModelRc::from(tiles.clone()));
            app.set_pics(ModelRc::from(pics.clone()));
        }
        Self {
            app,
            session,
            loader,
            picker_loader,
            finder,
            sounds,
            view: View { settings, ..View::default() },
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
            seen: Vec::new(),
            typing: None,
            looking: false,
            behind: false,
            busy: None,
            installing: None,
            is_closing: false,
            is_over: false,
            pickers: Vec::new(),
            tickets: 0,
            pics,
            drawn: 0,
            pics_asked: HashMap::new(),
            large: None,
        }
    }

    // ---- presses. Each makes one sound at most. What it did says which one.

    pub fn act(&mut self, action: Action) {
        self.press(|w| w.on_button(action));
    }

    pub fn choose(&mut self, row: usize) {
        self.press(|w| w.on_row(row));
    }

    pub fn typed(&mut self, text: &str) {
        self.press(|w| w.on_text(text));
    }

    pub fn point_at_tile(&mut self, tile: usize) {
        self.press(|w| w.on_tile(tile));
    }

    pub fn point_at_picture(&mut self, item: usize) {
        self.press(|w| w.on_picture(item));
    }

    /// If the press itself has no sound, it may still have taken the lamp somewhere else.
    fn press(&mut self, does: impl FnOnce(&mut Self) -> Option<Moment>) {
        let before = self.lamp();
        let moment = does(self).or_else(|| (self.lamp() != before).then_some(Moment::Move));
        if let Some(moment) = moment {
            self.sound(moment);
        }
    }

    /// Where the lamp is: in the grid, in the panel and among the pictures.
    fn lamp(&mut self) -> (usize, Option<usize>, Option<usize>) {
        (self.at, self.pages.last().map(|(_, at)| *at), self.picker().map(|picker| picker.at))
    }

    /// The end of the window is silent, whatever leads to it.
    fn sound(&mut self, moment: Moment) {
        if !self.is_over && !self.is_closing {
            self.sounds.play(moment);
        }
    }

    /// Whether the window is the one that the user looks at and that hears the buttons. Otherwise it is silent.
    pub fn front(&mut self, is_in_front: bool) {
        self.sounds.front(is_in_front && !self.is_over);
    }

    fn on_button(&mut self, action: Action) -> Option<Moment> {
        if self.is_waiting() {
            if self.busy.as_ref().is_some_and(|wait| wait.can_stop) && action == Action::Back {
                self.cancel();
                return Some(Moment::Back);
            }
            return None;
        }
        if self.typing.is_some() {
            return match action {
                Action::Back | Action::Menu => {
                    self.stop_typing();
                    Some(Moment::Back)
                }
                Action::Choose => {
                    let text = self.app.upgrade()?.invoke_typed_text();
                    self.on_text(&text)
                }
                _ => None,
            };
        }
        if self.pages.is_empty() {
            self.act_on_grid(action)
        } else if self.has_pictures() {
            self.act_on_pictures(action)
        } else {
            self.act_on_sheet(action)
        }
    }

    /// Whether the user can only wait, or cancel. The question about closing comes before that.
    fn is_waiting(&self) -> bool {
        self.busy.is_some() && !self.asks_to_close()
    }

    fn cancel(&mut self) {
        self.session.stop();
        self.busy = Some(CANCELLING.into());
        self.show_sheet();
    }

    fn act_on_grid(&mut self, action: Action) -> Option<Moment> {
        match action {
            Action::Move(step) => {
                self.at = self.grid.go(self.at, &mut self.column, step);
                self.scroll = self.grid.reveal(self.at, self.scroll);
                self.refresh();
                return None;
            }
            Action::Choose => match self.lit().cloned() {
                Some(entry) if entry.state.can_tick() => return self.toggle(&entry),
                Some(entry) => self.open(installs::page_of(&entry)),
                None => self.open(Page::Browse(None)),
            },
            Action::Options => {
                let page = installs::page_of(self.lit()?);
                self.open(page);
            }
            Action::Add if self.ready => self.open(Page::Confirm),
            Action::Menu => self.open(Page::Main),
            Action::Add | Action::Back => return None,
        }
        Some(Moment::Choose)
    }

    fn act_on_sheet(&mut self, action: Action) -> Option<Moment> {
        let rows = self.sheet.rows.len();
        match action {
            Action::Move(step) => {
                let by = match step {
                    Step::Up => -1,
                    Step::Down => 1,
                    Step::PageUp => -6,
                    Step::PageDown => 6,
                    Step::Left | Step::Right => return None,
                };
                let at = self.pages.last().map_or(0, |(_, at)| *at);
                self.point(at.saturating_add_signed(by).min(rows.saturating_sub(1)));
                None
            }
            Action::Choose => self.on_row(self.pages.last().map_or(0, |(_, at)| *at)),
            Action::Back => self.go_back(1),
            Action::Menu => self.go_back(usize::MAX),
            Action::Add | Action::Options => None,
        }
    }

    /// The menu button does nothing in the introduction, which has to be read or left page by page.
    fn go_back(&mut self, pages: usize) -> Option<Moment> {
        let before = self.pages.len();
        self.back(pages);
        (self.pages.len() < before).then_some(Moment::Back)
    }

    fn lit(&self) -> Option<&Entry> {
        self.entries.get(*self.order.get(self.at)?)
    }

    fn toggle(&mut self, entry: &Entry) -> Option<Moment> {
        let game = entry.game.as_ref()?;
        let settings = menu::choose(&self.view.settings, &game.place, |c| c.include = Some(!entry.ticked));
        // Shown at once; the worker's answer follows a moment later.
        if let Some(e) = self.entries.iter_mut().find(|e| e.key == entry.key) {
            e.ticked = !entry.ticked;
        }
        self.save(settings);
        self.refresh();
        Some(turned(!entry.ticked))
    }

    fn save(&mut self, settings: Settings) {
        self.keep(settings, Ask::Choose);
    }

    fn keep(&mut self, settings: Settings, ask: fn(Settings) -> Ask) {
        self.behind |= settings.folders != self.view.settings.folders;
        let looks_again = settings.lookups && !self.view.settings.lookups;
        self.sounds.turn(settings.sounds);
        self.view.settings = settings.clone();
        self.session.ask(ask(settings));
        if looks_again {
            // What could not be found before is worth another try.
            for entry in self.entries.iter().filter(|e| matches!(e.source, Source::Game { .. })) {
                self.asked.remove(&entry.key);
            }
            self.refresh();
        }
    }

    // ---- the panel

    pub fn open(&mut self, page: Page) {
        if page == Page::Intro(Stop::Ready) {
            self.save_introduced();
        }
        self.view.saves.refresh(&page);
        self.view.installers.refresh(&page);
        self.pages.push((page, 0));
        self.show_sheet();
    }

    /// Goes back this many pages, but not out of the introduction from a page it opened.
    pub fn back(&mut self, pages: usize) {
        self.stop_typing();
        // Below the question about closing, the install goes on.
        let pages = if self.asks_to_close() { 1 } else { pages };
        let left = if pages == usize::MAX { self.base() } else { self.pages.len().saturating_sub(pages) };
        self.pages.truncate(left);
        self.show_sheet();
    }

    /// How many pages to keep when everything else closes: those of the introduction.
    fn base(&self) -> usize {
        self.pages.iter().rposition(|(p, _)| matches!(p, Page::Intro(_))).map_or(0, |at| at + 1)
    }

    fn save_introduced(&mut self) {
        if !self.view.settings.introduced {
            let mut settings = self.view.settings.clone();
            settings.introduced = true;
            self.keep(settings, Ask::Keep);
        }
    }

    pub fn point(&mut self, row: usize) {
        if let Some((_, at)) = self.pages.last_mut() {
            *at = row;
        }
        if let Some(app) = self.app.upgrade() {
            app.set_row_at(row as i32);
        }
    }

    fn on_row(&mut self, row: usize) -> Option<Moment> {
        if self.is_waiting() || self.typing.is_some() {
            return None;
        }
        self.point(row);
        let (act, mark) = self.sheet.rows.get(row).map(|r| (r.act.clone(), r.mark))?;
        let moment = if let Mark::Switch(was_on) = mark { turned(!was_on) } else { Moment::Choose };
        match act {
            Act::Open(page) => {
                self.open(page);
                return Some(Moment::Choose);
            }
            Act::Back => return self.go_back(1),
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
            Act::Type(key) => {
                let title = self.title_of(&key)?;
                self.start_typing(Typing::Title(key), &title);
            }
            Act::TypeLaunch(key) => {
                let entry = self.entries.iter().find(|e| e.key == key)?;
                let line = menu::launch_to_type(entry, &self.view.settings)?;
                self.start_typing(Typing::Launch(key), &line);
            }
            Act::Search(key) => {
                let title = self.title_of(&key)?;
                self.start_typing(Typing::Search(key), &title);
            }
            Act::TakeKey => self.session.ask(Ask::TakeKey),
            Act::ForgetKey => self.session.ask(Ask::ForgetKey),
            Act::Saves(Do::Ask(ask)) => {
                if matches!(self.pages.last(), Some((Page::Saves(SavesPage::DriveMissing(..)), _))) {
                    self.pages.pop();
                }
                // Its row says "Not now".
                let is_no = ask == SavesAsk::DeclineList;
                self.ask_about_saves(ask);
                if is_no {
                    return Some(Moment::Back);
                }
            }
            Act::Saves(Do::Tick(key, place)) => {
                self.view.saves.tick(&key, &place);
                self.show_sheet();
            }
            Act::Saves(Do::Add(key, place)) => {
                let choose = |p: &Page| matches!(p, Page::Saves(SavesPage::Choose(_)));
                let at = self.pages.iter().rposition(|(p, _)| choose(p)).map_or(0, |at| at + 1);
                self.pages.truncate(at);
                self.ask_about_saves(SavesAsk::Measure(key, place));
            }
            Act::Installs(InstallsDo::Pick(installer, pick)) => {
                // Switches stay on their page. The others have one of their own, which has served.
                let pages = if matches!(pick, Pick::Delete(..) | Pick::Dlc(..)) { 0 } else { 1 };
                self.view.installers.pick(&installer, pick);
                self.back(pages);
            }
            Act::Installs(InstallsDo::Ask(ask)) => self.ask_about_installs(ask),
            Act::Installs(InstallsDo::Close) => {
                self.cancel_and_close();
                return None;
            }
            Act::EndIntro => {
                self.save_introduced();
                self.pages.clear();
                if self.view.trouble.is_some() {
                    self.pages.push((Page::NoSteam, 0));
                }
                self.show_sheet();
            }
            Act::Quit => {
                self.quit();
                return None;
            }
            Act::Nothing => return None,
        }
        Some(moment)
    }

    fn ask_about_saves(&mut self, ask: SavesAsk) {
        self.busy = ask.busy().map(Into::into);
        self.show_sheet();
        self.session.ask(Ask::Saves(ask));
    }

    /// From here on until the answer, no button does anything but cancel. So nothing waits behind the work.
    fn ask_about_installs(&mut self, ask: InstallsAsk) {
        if let InstallsAsk::Install(order) = &ask {
            self.installing = Some(installs::title(order));
        }
        self.busy = ask.busy();
        self.show_sheet();
        self.session.ask(Ask::Installs(ask));
    }

    // ---- closing

    /// Somebody wants to close the window. Whether it can close now: during an install, the user is asked first. To
    /// close it once more is a yes.
    pub fn may_close(&mut self) -> bool {
        if self.is_over {
            return true;
        }
        if self.is_closing {
            return false;
        }
        let Some(title) = self.installing.clone() else { return true };
        if self.asks_to_close() {
            self.cancel_and_close();
        } else {
            self.open(Page::Installs(InstallsPage::Close(title)));
        }
        false
    }

    fn asks_to_close(&self) -> bool {
        matches!(self.pages.last(), Some((Page::Installs(InstallsPage::Close(_)), _)))
    }

    fn drop_question(&mut self) {
        self.pages.retain(|(page, _)| !matches!(page, Page::Installs(InstallsPage::Close(_))));
    }

    fn cancel_and_close(&mut self) {
        self.is_closing = true;
        self.drop_question();
        self.cancel();
        Timer::single_shot(CLEAN_UP, || crate::with_window(Self::quit));
    }

    fn quit(&mut self) {
        self.is_over = true;
        self.sounds.front(false);
        let _ = slint::quit_event_loop();
    }

    /// The last thing before the program ends. So the output is free before Steam closes for a trip to Desktop Mode.
    pub fn finish(&mut self) {
        self.sounds.finish();
    }

    fn title_of(&self, key: &str) -> Option<String> {
        self.entries.iter().find(|e| e.key == key).map(|e| e.title.clone())
    }

    fn start_typing(&mut self, what: Typing, text: &str) {
        self.typing = Some(what);
        self.show_sheet();
        if let Some(app) = self.app.upgrade() {
            app.invoke_start_typing(text.into());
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

    fn on_text(&mut self, text: &str) -> Option<Moment> {
        match self.typing.clone()? {
            Typing::Title(key) => {
                let entry = self.entries.iter().find(|e| e.key == key);
                let settings = entry.and_then(|e| menu::renamed(e, &self.view.settings, text));
                // First, because the rows of the page below hold a copy of the settings.
                if let Some(settings) = settings {
                    self.save(settings);
                }
                self.back(1);
            }
            Typing::Launch(key) => {
                let entry = self.entries.iter().find(|e| e.key == key);
                let settings = entry.and_then(|e| menu::launch_typed(e, &self.view.settings, text));
                self.stop_typing();
                if let Some(settings) = settings {
                    self.save(settings);
                }
                self.show_sheet();
            }
            Typing::Search(key) => {
                let term: String = text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(200).collect();
                self.stop_typing();
                self.pages.retain(|(p, _)| !matches!(p, Page::CoverSearch(_) | Page::CoverGame(..)));
                self.open(Page::CoverGame(key, Some(term).filter(|t| !t.is_empty())));
            }
        }
        Some(Moment::Choose)
    }

    // ---- pictures to choose from

    /// Whether the open page shows pictures instead of rows.
    fn has_pictures(&self) -> bool {
        !self.is_waiting() && self.pages.last().is_some_and(|(p, _)| Picker::is_picture_page(p))
    }

    fn picker(&mut self) -> Option<&mut Picker> {
        let (page, _) = self.pages.last()?;
        self.pickers.iter_mut().rfind(|p| p.page == *page)
    }

    fn act_on_pictures(&mut self, action: Action) -> Option<Moment> {
        match action {
            Action::Move(step) => {
                if let Some(picker) = self.picker() {
                    picker.go(step);
                }
                self.draw_pictures();
                None
            }
            Action::Choose => self.pick(),
            Action::Back => self.go_back(1),
            Action::Menu => self.go_back(usize::MAX),
            Action::Add | Action::Options => None,
        }
    }

    fn pick(&mut self) -> Option<Moment> {
        match self.picker()?.lit()?.does.clone() {
            Does::Back => return self.go_back(1),
            Does::Open(pages) => {
                let search =
                    pages.iter().find_map(|p| if let Page::CoverSearch(key) = p { Some(key.clone()) } else { None });
                self.pages.extend(pages.into_iter().map(|p| (p, 0)));
                self.show_sheet();
                if let Some((key, title)) = search.and_then(|key| Some((key.clone(), self.title_of(&key)?))) {
                    self.start_typing(Typing::Search(key), &title);
                }
            }
            Does::Wear(wear) => {
                let key = self.picker().map(|p| p.key().to_string()).unwrap_or_default();
                let place = self.entries.iter().find(|e| e.key == key)?.game.as_ref()?.place.clone();
                self.busy = Some("Getting the picture".into());
                self.show_sheet();
                self.session.ask(Ask::Dress(place, wear));
            }
        }
        Some(Moment::Choose)
    }

    fn on_picture(&mut self, item: usize) -> Option<Moment> {
        if !self.has_pictures() {
            return None;
        }
        let picker = self.picker()?;
        if picker.at == item {
            return self.pick();
        }
        picker.point(item);
        self.draw_pictures();
        None
    }

    pub fn wheel_pictures(&mut self, by: f32) {
        if let Some(picker) = self.picker() {
            picker.wheel(by);
        }
        self.draw_pictures();
    }

    pub fn found(&mut self, ticket: u64, found: Found) {
        if matches!(found, Found::NewKey) {
            self.view.has_key = true;
        }
        if let Some(picker) = self.pickers.iter_mut().find(|p| p.ticket == ticket) {
            let before: Vec<_> = picker.items().cloned().collect();
            let heard = picker.hear(ticket, found);
            // Covers at the end leave the others as they are. Otherwise everything is drawn anew.
            let longer = picker.items().zip(&before).filter(|(now, old)| now == old).count() == before.len();
            if heard && !longer && self.drawn == ticket {
                self.drawn = 0;
            }
        }
        self.draw_pictures();
    }

    /// Opens the picker for a new picture page and forgets those of closed pages.
    fn sync_pickers(&mut self) {
        self.pickers.retain(|p| self.pages.iter().any(|(page, _)| *page == p.page));
        let Some((page, _)) = self.pages.last().filter(|_| self.has_pictures()) else { return };
        if self.pickers.iter().any(|p| p.page == *page) {
            return;
        }
        let (Page::Cover(key) | Page::CoverFiles(key, _) | Page::CoverGame(key, _) | Page::CoverGrids(key, ..)) = page
        else {
            return;
        };
        let Some(entry) = self.entries.iter().find(|e| e.key == *key) else { return };
        let look =
            self.view.settings.choices.get(std::path::Path::new(key)).map(|c| c.look.clone()).unwrap_or_default();
        let about = About {
            key: key.clone(),
            title: entry.title.clone(),
            look,
            now: entry.source.clone(),
            last_folder: self.view.settings.picture_folder.clone().filter(|f| f.is_dir()),
        };
        let high = self.app.upgrade().map_or(800.0, |app| app.get_units_high());
        self.tickets += 1;
        let picker = Picker::new(page.clone(), about, self.tickets, high);
        if let Some(question) = picker.question() {
            self.finder.ask(self.tickets, question);
        }
        self.pickers.push(picker);
    }

    /// Lets go of every picture on the picture page.
    fn drop_pictures(&mut self) {
        for (_, wanted) in self.pics_asked.drain() {
            wanted.store(false, Ordering::Relaxed);
        }
        if let Some((_, wanted)) = self.large.take() {
            wanted.store(false, Ordering::Relaxed);
        }
    }

    fn draw_pictures(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        app.set_picker_open(self.has_pictures());
        let top = self.has_pictures().then(|| self.pages.last().map(|(p, _)| p.clone())).flatten();
        let Some(at) = top.and_then(|page| self.pickers.iter().position(|p| p.page == page)) else {
            self.drop_pictures();
            self.drawn = 0;
            return;
        };
        let Some(picker) = self.pickers.get_mut(at) else { return };
        if let Some((which, page)) = picker.wants_more() {
            self.finder.ask(picker.ticket, Find::Grids { which, page });
        }
        let ticket = picker.ticket;
        if self.drawn != ticket {
            self.drop_pictures();
            self.drawn = ticket;
            self.pics.set_vec(Vec::new());
            app.set_large(Image::default());
        }
        let Some(picker) = self.pickers.get(at) else { return };
        let scale = app.get_u() * app.window().scale_factor();
        let pixels = |units: (f32, f32)| ((units.0 * scale).ceil() as u32, (units.1 * scale).ceil() as u32);
        for (i, (item, place)) in picker.items().zip(picker.places()).enumerate() {
            let before = self.pics.row_data(i);
            let mut pic = before.clone().unwrap_or_else(|| picture_of(item));
            pic.caption = picker.captioned(i);
            (pic.x, pic.y, pic.width, pic.height) = place;
            pic.near = picker.is_near(place);
            if pic.near && item.art != Source::None && !self.pics_asked.contains_key(&i) {
                let wanted = Arc::new(AtomicBool::new(true));
                self.pics_asked.insert(i, wanted.clone());
                let target = Target::Item(ticket, i);
                self.picker_loader.ask(Request {
                    target,
                    source: item.art.clone(),
                    size: pixels((place.2, place.3)),
                    wanted,
                });
            } else if !pic.near
                && let Some(wanted) = self.pics_asked.remove(&i)
            {
                wanted.store(false, Ordering::Relaxed);
                (pic.art, pic.has_art) = (Image::default(), false);
            }
            match before {
                None => self.pics.push(pic),
                Some(before) if before != pic => self.pics.set_row_data(i, pic),
                Some(_) => {}
            }
        }
        let headings =
            picker.headings().into_iter().map(|(text, note, y)| Heading { text: text.into(), note: note.into(), y });
        app.set_headings(ModelRc::new(VecModel::from(headings.collect::<Vec<_>>())));
        app.set_picker_title(picker.heading.as_str().into());
        app.set_picker_text(picker.message.as_str().into());
        app.set_picker_scroll(picker.scroll);
        app.set_picker_height(picker.height());
        app.set_pic_at(picker.at as i32);
        let lit = picker.lit();
        app.set_pic_name(lit.map_or("", |i| &i.label).into());
        app.set_pic_about(lit.map_or("", |i| &i.detail).into());
        app.set_pic_does(
            match lit.map(|i| &i.does) {
                Some(Does::Wear(_)) => "Use this",
                Some(Does::Open(_)) => "Open",
                Some(Does::Back) => "Keep",
                None => "",
            }
            .into(),
        );
        self.enlarge(&app, at, pixels(LARGE));
    }

    /// Shows the lit picture large: at first as it is, and in full once the lamp rests on it.
    fn enlarge(&mut self, app: &App, picker: usize, size: (u32, u32)) {
        let Some(picker) = self.pickers.get(picker) else { return };
        let (ticket, item) = (picker.ticket, picker.at);
        if self.large.as_ref().is_some_and(|(i, _)| *i == item) {
            return;
        }
        if let Some((_, wanted)) = self.large.take() {
            wanted.store(false, Ordering::Relaxed);
        }
        let small = self.pics.row_data(item).filter(|p| p.has_art).map(|p| p.art);
        app.set_has_large(small.is_some());
        app.set_large(small.unwrap_or_default());
        let Some(lit) = picker.lit() else { return };
        let source = lit.large.clone().unwrap_or_else(|| lit.art.clone());
        let wanted = Arc::new(AtomicBool::new(true));
        self.large = Some((item, wanted.clone()));
        if source != Source::None {
            Timer::single_shot(REST, move || {
                if wanted.load(Ordering::Relaxed) {
                    let request = Request { target: Target::Large(ticket, item), source, size, wanted };
                    crate::with_window(|w| w.picker_loader.ask(request));
                }
            });
        }
    }

    pub fn show_picture(&mut self, request: &Request, picture: Option<Picture>) {
        let Some(app) = self.app.upgrade().filter(|_| request.wanted.load(Ordering::Relaxed)) else { return };
        let Some(picture) = picture else {
            if let Target::Item(ticket, item) = request.target
                && ticket == self.drawn
                && let Some(pic) = self.pics.row_data(item)
            {
                // A painted cover stands in for a missing one.
                self.pics.set_row_data(item, Pic { broken: !pic.painted, ..pic });
            }
            return;
        };
        match request.target {
            Target::Item(ticket, item) if ticket == self.drawn => {
                let Some(mut pic) = self.pics.row_data(item) else { return };
                (pic.art, pic.has_art, pic.broken) = (Image::from_rgba8(picture), true, false);
                if self.large.as_ref().is_some_and(|(i, _)| *i == item) && !app.get_has_large() {
                    app.set_large(pic.art.clone());
                    app.set_has_large(true);
                }
                self.pics.set_row_data(item, pic);
            }
            Target::Large(ticket, item)
                if ticket == self.drawn && self.large.as_ref().is_some_and(|(i, _)| *i == item) =>
            {
                app.set_large(Image::from_rgba8(picture));
                app.set_has_large(true);
            }
            _ => {}
        }
    }

    fn show_sheet(&mut self) {
        let (app, is_waiting) = (self.app.upgrade(), self.is_waiting());
        self.view.looking = self.behind;
        if let Some(app) = &app {
            self.view.keyboard = app.get_keyboard();
        }
        self.view.now = jiff::Zoned::now();
        if let Some(wait) = self.busy.as_ref().filter(|_| is_waiting) {
            self.sheet = Sheet { title: wait.title.clone(), text: wait.text.clone(), rows: Vec::new() };
        } else {
            // A page about a game that is gone closes by itself.
            while let Some((page, at)) = self.pages.last_mut() {
                if let Some(sheet) = menu::sheet(page, &self.view) {
                    if matches!(page, Page::Main | Page::Settings | Page::Saves(_) | Page::Installs(_)) {
                        if let Some((_, old)) = self.seen.iter().find(|(seen, _)| seen == page) {
                            *at = saves::lamp(old, *at, &sheet);
                        }
                        self.seen.retain(|(seen, _)| seen != page);
                        self.seen.push((page.clone(), sheet.clone()));
                    }
                    *at = (*at).min(sheet.rows.len().saturating_sub(1));
                    self.sheet = sheet;
                    break;
                }
                self.pages.pop();
            }
            self.seen.retain(|(seen, _)| self.pages.iter().any(|(page, _)| page == seen));
        }
        if let Some((page, _)) = self.pages.last().filter(|_| self.busy.is_none()) {
            for ask in self.view.saves.wants(page) {
                self.session.ask(Ask::Saves(ask));
            }
            for ask in installs::wants(page, &mut self.view) {
                self.session.ask(Ask::Installs(ask));
            }
        }
        let Some(app) = app else { return };
        self.sync_pickers();
        self.draw_pictures();
        let open = is_waiting || !self.pages.is_empty() && !self.has_pictures();
        app.set_sheet_open(open);
        app.set_busy(is_waiting);
        app.set_can_stop(self.busy.as_ref().is_some_and(|wait| is_waiting && wait.can_stop));
        app.set_typing(self.typing.is_some());
        let (does, help) = match self.typing {
            Some(Typing::Search(_)) => ("Search", "Enter searches."),
            Some(Typing::Launch(_)) => ("Keep", "Enter keeps the options."),
            _ => ("Keep", "Enter keeps the title."),
        };
        app.set_typing_does(does.into());
        app.set_typing_help(help.into());
        // While it slides away it keeps its contents.
        if open {
            app.set_sheet_title(self.sheet.title.as_str().into());
            app.set_sheet_text(self.sheet.text.as_str().into());
            let step = match self.pages.last() {
                Some((Page::Intro(stop), _)) if !is_waiting => intro::progress(*stop),
                _ => String::new(),
            };
            app.set_sheet_step(step.into());
            let rows = self.sheet.rows.iter().map(|r| Row {
                label: r.label.as_str().into(),
                detail: r.detail.as_str().into(),
                is_switch: matches!(r.mark, Mark::Switch(_)),
                chosen: r.mark.on() == Some(true),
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
                self.behind |= on;
                self.refresh();
                if matches!(self.pages.last(), Some((Page::Intro(_), _))) {
                    self.show_sheet();
                }
            }
            // An install ends only with its own answer. This is about something from before.
            News::Busy(_) if self.installing.is_some() => {}
            News::Busy(text) => {
                self.busy = text.map(|text| text.as_str().into());
                self.show_sheet();
            }
            News::Step(wait) => {
                // One that was sent before the user cancelled says nothing new.
                let is_late = wait.can_stop && self.busy.as_ref().is_some_and(|now| now.title == CANCELLING);
                if !is_late {
                    self.busy = Some(wait);
                    // Otherwise the question about closing is there, and nothing changes on it.
                    if self.is_waiting() {
                        self.show_sheet();
                    }
                }
            }
            News::Saves(news) => self.hear_of_saves(*news),
            News::Installs(news) => self.hear_of_installs(*news),
            News::Note { title, text, ending } => {
                self.ended(ending);
                self.behind = false;
                if self.installing.is_none() {
                    self.busy = None;
                }
                // What says how something ended stays below, or nobody would ever read it.
                let is_unread = |page: &Page| matches!(page, Page::Note { .. } | Page::Installs(InstallsPage::Done(_)));
                let is_in_use = self.installing.is_some() || self.pages.last().is_some_and(|(page, _)| is_unread(page));
                if !is_in_use {
                    self.pages.truncate(self.base());
                }
                self.open(Page::Note { title, text });
            }
            News::Dressed { chosen, text } => {
                let title = if chosen.is_some() { "The picture is set" } else { "That did not work" };
                self.ended(if chosen.is_some() { Ending::Well } else { Ending::Badly });
                if let Some(settings) = chosen {
                    // Only what the worker chose. Everything else may be newer here.
                    for (place, choice) in settings.choices {
                        self.view.settings.choices.entry(place).or_default().look = choice.look;
                    }
                    self.view.settings.picture_folder = settings.picture_folder;
                    // Back to the game. After a failure, back to the pictures.
                    let game = self.pages.iter().position(|(p, _)| matches!(p, Page::Game(_)));
                    self.pages.truncate(game.map_or(0, |at| at + 1));
                }
                self.busy = None;
                self.open(Page::Note { title: title.into(), text });
            }
            News::Key { has_key, title, text, ending } => {
                self.ended(ending);
                self.view.has_key = has_key;
                self.busy = None;
                if matches!(self.pages.last(), Some((Page::Key, _))) {
                    self.pages.pop();
                }
                // They have more, or less, to show now.
                self.pickers.clear();
                self.open(Page::Note { title, text });
            }
            News::Leave => self.quit(),
        }
    }

    fn ended(&mut self, ending: Ending) {
        match ending {
            Ending::Well => self.sound(Moment::Done),
            Ending::Badly => self.sound(Moment::Failed),
            Ending::Quietly => {}
        }
    }

    fn hear_of_saves(&mut self, news: SavesNews) {
        match news {
            SavesNews::Done { key, title, text, worked, ending } => {
                self.ended(ending);
                self.busy = None;
                self.view.saves.look_again();
                if let Some(key) = &key {
                    self.view.saves.forget(key);
                }
                if worked {
                    // What the open pages were about has changed, up to the one that stays true.
                    let stays = |p: &Page| !matches!(p, Page::Saves(page) if !matches!(page, SavesPage::Game(_) | SavesPage::Spot | SavesPage::List));
                    let left = self.pages.iter().position(|(p, _)| !stays(p)).unwrap_or(self.pages.len());
                    self.pages.truncate(left);
                }
                if text.is_empty() {
                    self.show_sheet();
                } else {
                    self.open(Page::Note { title, text });
                }
            }
            SavesNews::DriveMissing(path, again) => {
                self.busy = None;
                self.open(Page::Saves(SavesPage::DriveMissing(path, Box::new(again))));
            }
            SavesNews::CopyMissing(key, copy) => {
                self.busy = None;
                self.open(Page::Saves(SavesPage::GiveUpWithout(key, copy)));
            }
            news => {
                if matches!(news, SavesNews::Measured(..)) {
                    self.busy = None;
                }
                self.view.saves.hear(news);
                self.show_sheet();
            }
        }
    }

    fn hear_of_installs(&mut self, news: InstallsNews) {
        match news {
            InstallsNews::Installed(finished) => {
                self.installing = None;
                self.drop_question();
                // Before the folders are looked through, so that the new list has it. Made here, because the window
                // saves what it has, and would write over a choice of the worker.
                let settings = menu::choose(&self.view.settings, finished.place(), |c| c.include = Some(true));
                self.keep(settings, Ask::Keep);
                self.ask_about_installs(InstallsAsk::End(finished));
            }
            InstallsNews::End(finished) => {
                self.ended(Ending::Well);
                self.busy = None;
                // The page about the installer has served. A message that nobody has read has not.
                self.pages.retain(|(page, _)| matches!(page, Page::Note { .. }));
                let is_new = |i: &usize| {
                    let game = self.entries.get(*i).and_then(|entry| entry.game.as_ref());
                    game.is_some_and(|game| game.place == finished.place())
                };
                self.at = self.order.iter().position(is_new).unwrap_or(self.at);
                self.layout();
                self.open(Page::Installs(InstallsPage::Done(finished)));
                self.close_if_wanted();
            }
            InstallsNews::Over { title, text, worked, ending } => {
                self.ended(ending);
                (self.busy, self.installing) = (None, None);
                self.drop_question();
                if worked {
                    // It was decided, so the question must not come up again below the answer.
                    let is_question = |page: &Page| matches!(page, Page::Installs(InstallsPage::Unsettled(_)));
                    self.pages.retain(|(page, _)| !is_question(page));
                }
                self.view.installers.look_again();
                self.open(Page::Note { title, text });
                self.close_if_wanted();
            }
            news => {
                self.view.installers.hear(news);
                self.show_sheet();
            }
        }
    }

    fn close_if_wanted(&mut self) {
        if self.is_closing {
            self.quit();
        }
    }

    fn take(&mut self, mut view: View) {
        // This window is where choices are made, and there may be newer ones by now.
        view.settings = self.view.settings.clone();
        view.saves = std::mem::take(&mut self.view.saves);
        view.installers = std::mem::take(&mut self.view.installers);
        view.installers.look_again();
        let first = !std::mem::replace(&mut self.ready, true);
        self.behind = false;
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
            let known = self.view.settings.introduced;
            self.pages.push((if known { Page::Browse(None) } else { Page::Intro(Stop::Welcome) }, 0));
        }
        if self.view.trouble.is_some() && self.pages.is_empty() {
            self.pages.push((Page::NoSteam, 0));
        }
        self.show_sheet();
        self.layout();
    }

    // ---- the grid

    pub fn resized(&mut self) {
        // Pictures were made for the old size.
        self.asked.clear();
        self.layout();
        let high = self.app.upgrade().map_or(800.0, |app| app.get_units_high());
        for picker in &mut self.pickers {
            picker.resize(high);
        }
        self.drawn = 0;
        self.draw_pictures();
    }

    fn on_tile(&mut self, tile: usize) -> Option<Moment> {
        let place = self.order.iter().position(|t| *t == tile).unwrap_or(0);
        if place == self.at {
            return self.on_button(Action::Choose);
        }
        self.at = place;
        self.layout();
        None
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
            tile.dim = entry.is_dim();
            tile.near = self.grid.is_near(place, self.scroll);
            if tile.near && self.asked.insert(entry.key.clone()) {
                let (target, wanted) = (Target::Game(entry.key.clone()), Arc::new(AtomicBool::new(true)));
                self.loader.ask(Request { target, source: entry.source.clone(), size, wanted });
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
        let count = |state| self.entries.iter().filter(|e| e.state == state).count();
        let no_folders = self.ready && self.view.settings.folders.is_empty();
        let headline = if self.looking || !self.ready {
            "Looking through your folders".to_string()
        } else if no_folders {
            "Welcome to MachineCove".into()
        } else if self.view.trouble.is_some() {
            "Steam is not ready".into()
        } else {
            counted_in_words(count(State::Waiting), count(State::Installer), count(State::NotReady))
        };
        app.set_headline(headline.into());
        app.set_empty_above(self.ready && !self.looking && self.above() == 0);
        app.set_rest(
            if no_folders {
                "Open the menu and choose the folder that holds your games."
            } else if self.view.trouble.is_some() {
                "Start Steam and sign in once. Then open the menu and choose \"Look for new games\"."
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
                Some(e) if e.state == State::Installer => "Open",
                _ => "",
            }
            .into(),
        );
        // An installer has only the one page.
        app.set_has_options(lit.is_some_and(|e| e.state != State::Installer));
    }

    pub fn show_cover(&mut self, request: &Request, picture: Option<Picture>) {
        let Target::Game(key) = &request.target else { return };
        // It may have scrolled away or changed while loading.
        let Some(at) = self.entries.iter().position(|e| e.key == *key && e.source == request.source) else {
            return;
        };
        if let Some(mut tile) = self.tiles.row_data(at)
            && self.asked.contains(key)
        {
            // Without a picture, an older one must not stay either.
            tile.has_art = picture.is_some();
            tile.art = picture.map(Image::from_rgba8).unwrap_or_default();
            self.tiles.set_row_data(at, tile);
        }
    }
}

fn picture_of(item: &crate::picker::Item) -> Pic {
    let title = item.painted.as_deref().unwrap_or_default();
    let hull = painted::hull(title);
    Pic {
        label: item.label.as_str().into(),
        detail: item.detail.as_str().into(),
        card: item.art == Source::None && item.painted.is_none(),
        painted: item.painted.is_some(),
        title: title.into(),
        paint: colour(hull.paint),
        band: colour(hull.band),
        ink: colour(hull.ink),
        size: lettering(title),
        chosen: item.chosen,
        ..Pic::default()
    }
}

fn colour(c: u32) -> Color {
    Color::from_argb_encoded(0xff00_0000 | c)
}

/// The headline: what there is above the waterline.
fn counted_in_words(new: usize, installers: usize, unready: usize) -> String {
    match (new, installers, unready) {
        (0, 0, 0) => "All games added".into(),
        (0, 0, 1) => "1 game is not ready yet".into(),
        (0, 0, n) => format!("{n} games are not ready yet"),
        (0, n, _) => saves::count(n, "installer"),
        (n, 0, _) => saves::count(n, "new game"),
        (n, m, _) => format!("{}, {}", saves::count(n, "new game"), saves::count(m, "installer")),
    }
}

/// The words on the big button. Ticks count at once, before the worker has caught up.
fn go(view: &View, entries: &[Entry]) -> String {
    let adds = entries.iter().filter(|e| e.state.can_tick() && e.ticked).count();
    let others = view.changes.len().saturating_sub(view.adds);
    let games = |n| if n == 1 { "1 game".to_string() } else { format!("{n} games") };
    let changes = if others == 1 { "1 change".to_string() } else { format!("{others} changes") };
    match (adds, others) {
        (0, 0) if view.covers == 1 => "Add missing pictures to 1 game".into(),
        (0, 0) if view.covers > 1 => format!("Add missing pictures to {} games", view.covers),
        (0, 0) => String::new(),
        (_, 0) => format!("Add {} to Steam", games(adds)),
        (0, _) => format!("Make {changes} in Steam"),
        _ => format!("Add {}, make {changes}", games(adds)),
    }
}

fn painted_tile(entry: &Entry, tile: Tile) -> Tile {
    let hull = painted::hull(&entry.title);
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

/// The sound of a switch that is now on, or off.
fn turned(on: bool) -> Moment {
    if on { Moment::On } else { Moment::Off }
}

#[cfg(test)]
mod installing;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_headline_counts_installers_as_what_they_are() {
        for (counted, words) in [
            ((0, 0, 0), "All games added"),
            ((1, 0, 3), "1 new game"),
            ((2, 0, 0), "2 new games"),
            ((0, 1, 0), "1 installer"),
            ((0, 2, 1), "2 installers"),
            ((3, 1, 0), "3 new games, 1 installer"),
            ((0, 0, 1), "1 game is not ready yet"),
            ((0, 0, 2), "2 games are not ready yet"),
        ] {
            assert_eq!(counted_in_words(counted.0, counted.1, counted.2), words);
        }
    }
}
