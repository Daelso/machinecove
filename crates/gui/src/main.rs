//! A trial of MachineCove's window: a grid of covers to steer with a controller. It changes nothing.

mod covers;
mod games;
mod grid;
mod pad;

use clap::Parser;
use covers::{Loader, Picture, Request};
use games::Game;
use grid::{Grid, Step};
use pad::Action;
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Timer, TimerMode, VecModel};
use std::cell::RefCell;
use std::collections::HashSet;
use std::error::Error;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

/// Generated from `app.slint`.
#[allow(unsafe_code, clippy::all, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod ui {
    slint::include_modules!();
}
use ui::{App, Tile};

/// Hull paint, the colour below the painted waterline, and lettering that stands out on the paint.
const HULLS: [(u32, u32, u32); 8] = [
    (0x8a3027, 0x1f2f36, 0xfff1dc),
    (0x1f6650, 0xb5382a, 0xf1f8ee),
    (0xdba526, 0x26363d, 0x1b2226),
    (0x24468a, 0xc9472b, 0xeef3ff),
    (0xd5dcd8, 0x8a3027, 0x1c2a2f),
    (0xb8481a, 0x20343c, 0xfff6ea),
    (0x4d4379, 0xdba526, 0xf4f0ff),
    (0x4c6872, 0x8a3027, 0xf4fafa),
];

#[derive(Parser)]
#[command(name = "machinecove-gui", version, about = "A trial of MachineCove's window. It changes nothing.")]
struct Cli {
    /// Folders that hold your games
    folders: Vec<PathBuf>,
    /// Show this many made-up games instead
    #[arg(long, value_name = "COUNT")]
    demo: Option<usize>,
    /// Stay in a window
    #[arg(long)]
    window: bool,
    /// Take a picture of the window and close
    #[arg(long, value_name = "FILE", hide = true)]
    shot: Option<PathBuf>,
    /// Steps to take first, for a picture: up, down, left, right, choose, add, undo
    #[arg(long, value_delimiter = ',', hide = true)]
    steps: Vec<String>,
    #[arg(long, value_parser = size, hide = true)]
    size: Option<(u32, u32)>,
    /// Travel up and down for some seconds and report how smooth it was
    #[arg(long, value_name = "SECONDS", hide = true)]
    measure: Option<u64>,
}

fn size(text: &str) -> Result<(u32, u32), String> {
    let (w, h) = text.split_once('x').ok_or("use 1280x800")?;
    Ok((w.parse().map_err(|_| "width?")?, h.parse().map_err(|_| "height?")?))
}

struct State {
    app: slint::Weak<App>,
    games: Vec<Game>,
    /// Which game is at each place in the grid.
    order: Vec<usize>,
    tiles: Rc<VecModel<Tile>>,
    grid: Grid,
    /// The place the lamp is on.
    at: usize,
    column: usize,
    scroll: f32,
    asked: HashSet<usize>,
    loader: Loader,
    /// What was added last, to take it back.
    added: Vec<usize>,
}

impl State {
    fn act(&mut self, action: Action) {
        match action {
            Action::Move(step) => {
                self.at = self.grid.go(self.at, &mut self.column, step);
                self.scroll = self.grid.reveal(self.at, self.scroll);
                self.refresh();
            }
            Action::Choose => {
                if let Some(game) = self.order.get(self.at).and_then(|g| self.games.get_mut(*g))
                    && game.waiting
                {
                    game.ticked = !game.ticked;
                    self.refresh();
                }
            }
            Action::Add => {
                let chosen: Vec<usize> = self.with(|g| g.waiting && g.ticked);
                if !chosen.is_empty() {
                    self.added.clone_from(&chosen);
                    self.set_waiting(&chosen, false);
                }
            }
            Action::Undo => {
                let back = std::mem::take(&mut self.added);
                if !back.is_empty() {
                    self.set_waiting(&back, true);
                }
            }
            Action::Close => {
                let _ = slint::quit_event_loop();
            }
        }
    }

    fn with(&self, test: impl Fn(&Game) -> bool) -> Vec<usize> {
        self.order.iter().copied().filter(|g| self.games.get(*g).is_some_and(&test)).collect()
    }

    /// Moves games across the waterline. The lamp stays with its game.
    fn set_waiting(&mut self, chosen: &[usize], waiting: bool) {
        let lit = self.order.get(self.at).copied();
        for g in chosen {
            if let Some(game) = self.games.get_mut(*g) {
                game.waiting = waiting;
            }
        }
        let rest: Vec<usize> = self.order.iter().copied().filter(|g| !chosen.contains(g)).collect();
        // Games just moved go first in their new section, where they are easy to spot.
        let all: Vec<usize> = chosen.iter().copied().chain(rest).collect();
        let (above, below): (Vec<usize>, Vec<usize>) =
            all.into_iter().partition(|g| self.games.get(*g).is_some_and(|g| g.waiting));
        self.order = above.into_iter().chain(below).collect();
        self.at = self.order.iter().position(|g| Some(*g) == lit).unwrap_or(0);
        self.layout();
    }

    fn layout(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        let to_add = self.with(|g| g.waiting).len();
        self.grid = Grid::new(app.get_units_wide(), app.get_units_high(), to_add, self.order.len());
        self.column = self.at.saturating_sub(if self.at < to_add { 0 } else { to_add }) % self.grid.columns;
        self.scroll = self.grid.reveal(self.at, self.scroll);
        self.refresh();
    }

    fn refresh(&mut self) {
        let Some(app) = self.app.upgrade() else { return };
        let pixels = |units: f32| (units * app.get_u() * app.window().scale_factor()).ceil() as u32;
        let size = (pixels(self.grid.cover.0), pixels(self.grid.cover.1));
        for (place, g) in self.order.iter().enumerate() {
            let (Some(game), Some(mut tile)) = (self.games.get(*g), self.tiles.row_data(*g)) else { continue };
            let before = tile.clone();
            (tile.x, tile.y) = self.grid.position(place);
            (tile.waiting, tile.ticked) = (game.waiting, game.ticked);
            tile.near = self.grid.is_near(place, self.scroll);
            if tile.near
                && self.asked.insert(*g)
                && let Some(source) = game.source.clone()
            {
                self.loader.ask(Request { game: *g, source, size });
            } else if !tile.near && self.asked.remove(g) {
                (tile.art, tile.has_art) = (Image::default(), false);
            }
            if tile != before {
                self.tiles.set_row_data(*g, tile);
            }
        }
        let waiting = self.with(|g| g.waiting).len();
        app.set_cover_width(self.grid.cover.0);
        app.set_cover_height(self.grid.cover.1);
        app.set_waterline(self.grid.waterline);
        app.set_content_height(self.grid.height);
        app.set_scroll(self.scroll);
        app.set_to_add(waiting as i32);
        app.set_ticked(self.with(|g| g.waiting && g.ticked).len() as i32);
        app.set_in_steam((self.order.len() - waiting) as i32);
        app.set_can_undo(!self.added.is_empty());
        if let Some(g) = self.order.get(self.at)
            && let Some(game) = self.games.get(*g)
        {
            app.set_at(*g as i32);
            app.set_name(game.title.as_str().into());
            app.set_about(
                if self.added.contains(g) { "Added, in this trial only" } else { game.about.as_str() }.into(),
            );
        }
    }

    fn show(&mut self, game: usize, picture: Option<Picture>) {
        // It may have scrolled away while loading.
        if let (Some(picture), Some(mut tile)) = (picture, self.tiles.row_data(game))
            && self.asked.contains(&game)
        {
            (tile.art, tile.has_art) = (Image::from_rgba8(picture), true);
            self.tiles.set_row_data(game, tile);
        }
    }
}

fn blank_tile(game: &Game) -> Tile {
    let sum = game.title.bytes().fold(7u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
    let (paint, band, ink) = HULLS.get(sum as usize % HULLS.len()).copied().unwrap_or(HULLS[0]);
    let colour = |c: u32| Color::from_argb_encoded(0xff00_0000 | c);
    Tile {
        title: game.title.as_str().into(),
        paint: colour(paint),
        band: colour(band),
        ink: colour(ink),
        size: lettering(&game.title),
        ..Default::default()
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

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn with_state(f: impl FnOnce(&mut State)) {
    STATE.with(|s| {
        if let Ok(mut s) = s.try_borrow_mut()
            && let Some(s) = s.as_mut()
        {
            f(s);
        }
    });
}

fn action(name: &str) -> Option<Action> {
    Some(match name.to_lowercase().as_str() {
        "up" => Action::Move(Step::Up),
        "down" => Action::Move(Step::Down),
        "left" => Action::Move(Step::Left),
        "right" => Action::Move(Step::Right),
        "page-up" => Action::Move(Step::PageUp),
        "page-down" => Action::Move(Step::PageDown),
        "choose" => Action::Choose,
        "add" | "x" => Action::Add,
        "undo" | "b" => Action::Undo,
        "close" => Action::Close,
        _ => return None,
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let started = Instant::now();
    let cli = Cli::parse();
    let home = std::env::home_dir().ok_or("no home folder is set")?;
    let cache = home.join(".cache/machinecove/covers");
    let games = match cli.demo {
        Some(count) => games::demo(count, &cache),
        None => games::load(&cli.folders, &home, &cache)?,
    };

    let app = App::new()?;
    if let Some((w, h)) = cli.size {
        app.window().set_size(slint::PhysicalSize::new(w, h));
    } else if !cli.window {
        app.window().set_fullscreen(true);
    }
    let tiles = Rc::new(VecModel::from(games.iter().map(blank_tile).collect::<Vec<_>>()));
    app.set_tiles(ModelRc::from(tiles.clone()));
    let loader = Loader::start(|game, picture| {
        let _ = slint::invoke_from_event_loop(move || with_state(|s| s.show(game, picture)));
    });
    let state = State {
        app: app.as_weak(),
        order: (0..games.len()).collect(),
        games,
        tiles,
        grid: Grid::new(1280.0, 800.0, 0, 0),
        at: 0,
        column: 0,
        scroll: 0.0,
        asked: HashSet::new(),
        loader,
        added: Vec::new(),
    };
    STATE.with(|s| *s.borrow_mut() = Some(state));
    with_state(State::layout);

    app.on_resized(|| {
        // Pictures were made for the old size.
        let _ = slint::invoke_from_event_loop(|| {
            with_state(|s| {
                s.asked.clear();
                s.layout();
            });
        });
    });
    let weak = app.as_weak();
    app.on_pressed(move |key| {
        let Some(action) = action(&key) else { return false };
        if let Some(app) = weak.upgrade() {
            app.set_keyboard(true);
        }
        with_state(|s| s.act(action));
        true
    });
    app.on_pointed(|game| {
        with_state(|s| {
            let place = s.order.iter().position(|g| *g as i32 == game).unwrap_or(0);
            if place == s.at {
                s.act(Action::Choose);
            } else {
                s.at = place;
                s.layout();
            }
        });
    });
    app.on_wheel(|by| {
        with_state(|s| {
            s.scroll = s.grid.clamp(s.scroll + by);
            s.refresh();
        });
    });
    app.on_add(|| with_state(|s| s.act(Action::Add)));

    let weak = app.as_weak();
    std::thread::spawn(move || {
        pad::run(|action| {
            weak.upgrade_in_event_loop(move |app| {
                app.set_keyboard(false);
                with_state(|s| s.act(action));
            })
            .is_ok()
        });
    });

    // Glide only once everything is in its place.
    let (weak, posing) = (app.as_weak(), cli.shot.is_some());
    Timer::single_shot(Duration::from_millis(300), move || {
        if let Some(app) = weak.upgrade() {
            app.set_still(posing);
        }
    });

    let frames = Rc::new(RefCell::new(Vec::<Instant>::new()));
    let count = frames.clone();
    app.window().set_rendering_notifier(move |when, _| {
        if matches!(when, slint::RenderingState::AfterRendering)
            && let Ok(mut frames) = count.try_borrow_mut()
        {
            frames.push(Instant::now());
        }
    })?;

    let shooter = Timer::default();
    if let Some(path) = cli.shot {
        let (weak, steps) = (app.as_weak(), cli.steps);
        Timer::single_shot(Duration::from_millis(400), move || {
            for step in steps.iter().filter_map(|s| action(s)) {
                with_state(|s| s.act(step));
            }
        });
        shooter.start(TimerMode::SingleShot, Duration::from_millis(5000), move || {
            if let Some(shot) = weak.upgrade().and_then(|app| app.window().take_snapshot().ok()) {
                let _ =
                    image::save_buffer(&path, shot.as_bytes(), shot.width(), shot.height(), image::ColorType::Rgba8);
            }
            let _ = slint::quit_event_loop();
        });
    }
    let traveller = Timer::default();
    if let Some(seconds) = cli.measure {
        let (begin, mut down) = (Instant::now(), true);
        traveller.start(TimerMode::Repeated, HURRY, move || {
            if begin.elapsed() > Duration::from_secs(seconds) {
                let _ = slint::quit_event_loop();
            }
            with_state(|s| {
                let before = s.at;
                s.act(Action::Move(if down { Step::Down } else { Step::Up }));
                if s.at == before {
                    down = !down;
                }
            });
        });
    }

    app.run()?;
    report(started, &frames.borrow());
    Ok(())
}

const HURRY: Duration = Duration::from_millis(60);

fn report(started: Instant, frames: &[Instant]) {
    let Some(first) = frames.first() else { return };
    let mut gaps: Vec<f32> = frames
        .iter()
        .zip(frames.iter().skip(1))
        .map(|(a, b)| (*b - *a).as_secs_f32() * 1000.0)
        .filter(|ms| *ms < 1000.0)
        .collect();
    gaps.sort_by(f32::total_cmp);
    let at = |share: f32| gaps.get((gaps.len() as f32 * share) as usize).copied().unwrap_or(0.0);
    println!(
        "first frame after {:.0} ms; {} frames; time between frames: middle {:.1} ms, slowest 1% {:.1} ms, worst {:.1} ms",
        (*first - started).as_secs_f32() * 1000.0,
        frames.len(),
        at(0.5),
        at(0.99),
        gaps.last().copied().unwrap_or(0.0)
    );
}
