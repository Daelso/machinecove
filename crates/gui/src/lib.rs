//! MachineCove's window: a grid of covers and a side panel, made for a controller and a couch.

mod covers;
mod finder;
mod grid;
mod installs;
mod intro;
mod menu;
mod pad;
mod picker;
mod saves;
mod session;
mod sound;
mod window;

use clap::Args;
use covers::Loader;
use finder::Finder;
use grid::Step;
use machinecove_engine::album::Album;
use machinecove_engine::key::Keyring;
use machinecove_engine::{Error, Result, here};
use pad::{Action, Front};
use session::{Ask, Session};
use slint::{CloseRequestResponse, ComponentHandle, Timer, TimerMode};
use sound::Sounds;
use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use window::Window;

/// Generated from `app.slint`.
#[allow(unsafe_code, clippy::all, clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod ui {
    slint::include_modules!();
}
use ui::App;

/// How to open the window. Mostly for taking pictures of it and measuring it.
#[derive(Args, Debug, Default)]
pub struct Pose {
    /// Stay in a window instead of filling the screen
    #[arg(long)]
    windowed: bool,
    /// Take a picture of the window and close
    #[arg(long, value_name = "FILE")]
    shot: Option<PathBuf>,
    /// Buttons to press first, for a picture or for measuring
    #[arg(long, value_delimiter = ',')]
    steps: Vec<String>,
    #[arg(long, value_parser = size)]
    size: Option<(u32, u32)>,
    /// Travel up and down for some seconds and report how smooth it was
    #[arg(long, value_name = "SECONDS")]
    measure: Option<u64>,
}

fn size(text: &str) -> std::result::Result<(u32, u32), String> {
    let (w, h) = text.split_once('x').ok_or("use 1280x800")?;
    Ok((w.parse().map_err(|_| "width?")?, h.parse().map_err(|_| "height?")?))
}

impl Pose {
    /// When the asked button is pressed.
    fn moment(&self, step: usize) -> Duration {
        Duration::from_millis(1500 + 150 * step as u64)
    }

    /// When measuring begins: once the page to measure is open and filled.
    fn ready(&self) -> Duration {
        if self.steps.is_empty() { Duration::ZERO } else { self.moment(self.steps.len()) + Duration::from_secs(1) }
    }
}

thread_local! {
    static WINDOW: RefCell<Option<Window>> = const { RefCell::new(None) };
}

/// Runs `f` on the window's state once the current event is done with it.
fn later(f: impl FnOnce(&mut Window) + Send + 'static) {
    let _ = slint::invoke_from_event_loop(move || with_window(f));
}

fn with_window(f: impl FnOnce(&mut Window)) {
    WINDOW.with(|w| {
        if let Ok(mut w) = w.try_borrow_mut()
            && let Some(w) = w.as_mut()
        {
            f(w);
        }
    });
}

fn action(key: &str) -> Option<Action> {
    Some(match key.to_lowercase().as_str() {
        "up" => Action::Move(Step::Up),
        "down" => Action::Move(Step::Down),
        "left" => Action::Move(Step::Left),
        "right" => Action::Move(Step::Right),
        "page-up" => Action::Move(Step::PageUp),
        "page-down" => Action::Move(Step::PageDown),
        "choose" => Action::Choose,
        "x" => Action::Add,
        "o" | "y" => Action::Options,
        "back" | "b" => Action::Back,
        "menu" | "m" => Action::Menu,
        _ => return None,
    })
}

pub fn run(pose: Pose) -> Result<()> {
    let started = Instant::now();
    here::installed()?;
    open(pose, started).map_err(|e| Error::new(format!("the window could not be opened: {e}")))
}

fn open(pose: Pose, started: Instant) -> std::result::Result<(), Box<dyn std::error::Error>> {
    let app = App::new()?;
    if let Some((w, h)) = pose.size {
        app.window().set_size(slint::PhysicalSize::new(w, h));
    } else if !pose.windowed {
        app.window().set_fullscreen(true);
    }
    let (session, settings) = Session::start(|news| later(move |w| w.hear(news)))?;
    session.ask(Ask::Scan);
    let (data, lookups) = (here::data_folder()?, session.lookups().clone());
    let album = Album::new(&data, &here::cache_folder()?, &lookups);
    let loader =
        Loader::start(album.clone(), &lookups, |request, picture| later(move |w| w.show_cover(&request, picture)));
    let pictures =
        Loader::start(album.clone(), &lookups, |request, picture| later(move |w| w.show_picture(&request, picture)));
    let ring = Keyring::new(&data, &here::home()?);
    let finder = Finder::start(album, ring, &lookups, |ticket, found| later(move |w| w.found(ticket, found)));
    let is_silent = pose.shot.is_some() || pose.measure.is_some();
    let sounds = if is_silent { Sounds::none() } else { Sounds::new(settings.sounds) };
    let window = Window::new(app.as_weak(), session, settings, loader, pictures, finder, sounds);
    WINDOW.with(|w| *w.borrow_mut() = Some(window));
    with_window(Window::layout);
    let front = Arc::new(Front::default());
    connect(&app, &front);

    let weak = app.as_weak();
    std::thread::spawn(move || {
        pad::run(&front, |action| {
            let front = front.clone();
            weak.upgrade_in_event_loop(move |app| {
                if is_meant_for(&app, &front) {
                    app.set_keyboard(false);
                    with_window(|w| w.act(action));
                }
            })
            .is_ok()
        });
    });

    // Glide only once everything is in its place.
    let (weak, posing) = (app.as_weak(), pose.shot.is_some());
    Timer::single_shot(Duration::from_millis(300), move || {
        if let Some(app) = weak.upgrade() {
            app.set_still(posing);
        }
    });

    let frames = Rc::new(RefCell::new(Vec::<Instant>::new()));
    let _timers = (picture(&app, &pose), travel(&pose));
    if pose.measure.is_some() {
        let count = frames.clone();
        app.window().set_rendering_notifier(move |when, _| {
            if matches!(when, slint::RenderingState::AfterRendering)
                && let Ok(mut frames) = count.try_borrow_mut()
            {
                frames.push(Instant::now());
            }
        })?;
    }
    let ready = Instant::now() + pose.ready();
    app.run()?;
    with_window(Window::finish);
    report(started, ready, &frames.borrow());
    Ok(())
}

/// Whether a press of the controller, which took a moment to get here, is still meant for this window.
fn is_meant_for(app: &App, front: &Front) -> bool {
    // The window knows a little before it tells.
    front.tell(app.get_in_front());
    front.listens()
}

fn connect(app: &App, front: &Arc<Front>) {
    app.window().on_close_requested(|| {
        let mut may_close = true;
        with_window(|w| may_close = w.may_close());
        if may_close { CloseRequestResponse::HideWindow } else { CloseRequestResponse::KeepWindowShown }
    });
    app.on_resized(|| later(Window::resized));
    let front = front.clone();
    app.on_fronted(move |is_in_front| {
        front.tell(is_in_front);
        later(move |w| w.front(is_in_front));
    });
    let weak = app.as_weak();
    app.on_pressed(move |key| {
        // Escape goes back, and opens the menu where there is nothing to go back to.
        let open = weak.upgrade().is_some_and(|a| a.get_sheet_open() || a.get_picker_open());
        let key = if key == "escape" { if open { "back" } else { "menu" } } else { key.as_str() };
        let Some(action) = action(key) else { return false };
        if let Some(app) = weak.upgrade() {
            app.set_keyboard(true);
        }
        with_window(|w| w.act(action));
        true
    });
    app.on_pointed(|tile| with_window(|w| w.point_at_tile(tile.max(0) as usize)));
    app.on_wheel(|by| with_window(|w| w.wheel(by)));
    app.on_pic_pointed(|item| later(move |w| w.point_at_picture(item.max(0) as usize)));
    app.on_pic_wheel(|by| later(move |w| w.wheel_pictures(by)));
    app.on_add(|| with_window(|w| w.act(Action::Add)));
    app.on_menu(|| with_window(|w| w.act(Action::Menu)));
    app.on_back(|| with_window(|w| w.act(Action::Back)));
    // Later, because these replace the very rows the click came from.
    app.on_row_chosen(|row| later(move |w| w.choose(row.max(0) as usize)));
    app.on_row_pointed(|row| later(move |w| w.point(row.max(0) as usize)));
    app.on_typed(|text| {
        let text = text.to_string();
        later(move |w| w.typed(&text));
    });
}

/// Presses the asked buttons, takes a picture and closes.
fn picture(app: &App, pose: &Pose) -> Option<Timer> {
    for (i, step) in pose.steps.iter().filter_map(|s| action(s)).enumerate() {
        Timer::single_shot(pose.moment(i), move || with_window(|w| w.act(step)));
    }
    let path = pose.shot.clone()?;
    let (timer, weak) = (Timer::default(), app.as_weak());
    timer.start(TimerMode::SingleShot, Duration::from_millis(6000), move || {
        if let Some(shot) = weak.upgrade().and_then(|app| app.window().take_snapshot().ok()) {
            let (w, h) = (shot.width(), shot.height());
            let _ = image::save_buffer(&path, shot.as_bytes(), w, h, image::ColorType::Rgba8);
        }
        let _ = slint::quit_event_loop();
    });
    Some(timer)
}

fn travel(pose: &Pose) -> Option<Timer> {
    let (seconds, begin, timer) = (pose.measure?, Instant::now() + pose.ready(), Timer::default());
    // Turns before the end, where nothing moves. The pages are shorter than the games.
    let far = if pose.steps.is_empty() { 60 } else { 20 };
    let mut steps = 0u32;
    timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
        if Instant::now() < begin {
            return;
        }
        if begin.elapsed() > Duration::from_secs(seconds) {
            let _ = slint::quit_event_loop();
        }
        steps += 1;
        let step = if (steps / far).is_multiple_of(2) { Step::Down } else { Step::Up };
        with_window(|w| w.act(Action::Move(step)));
    });
    Some(timer)
}

fn report(started: Instant, ready: Instant, frames: &[Instant]) {
    let Some(first) = frames.first() else { return };
    let mut gaps: Vec<f32> = frames
        .iter()
        .zip(frames.iter().skip(1))
        .filter(|(a, _)| **a >= ready)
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

#[cfg(test)]
mod tests {
    use super::*;
    use slint::platform::PointerEventButton;
    use slint::platform::WindowEvent::{KeyPressed, PointerPressed, PointerReleased, WindowActiveChanged};

    /// The window as it is drawn, but without a screen.
    struct Screen {
        app: App,
        told: Rc<RefCell<Vec<bool>>>,
    }

    impl Screen {
        fn new() -> Self {
            i_slint_backend_testing::init_no_event_loop();
            let app = App::new().unwrap();
            let told = Rc::new(RefCell::new(Vec::new()));
            let notes = told.clone();
            app.on_fronted(move |is_in_front| notes.borrow_mut().push(is_in_front));
            Self { app, told }
        }

        /// What the window has told since the last time.
        fn told(&self) -> Vec<bool> {
            slint::platform::update_timers_and_animations();
            self.told.take()
        }

        fn activate(&self, is_active: bool) -> Vec<bool> {
            self.app.window().dispatch_event(WindowActiveChanged(is_active));
            self.told()
        }

        fn type_something(&self) -> Vec<bool> {
            self.app.set_sheet_open(true);
            self.app.set_typing(true);
            self.app.invoke_start_typing("Ox".into());
            self.told()
        }

        fn end_typing(&self) -> Vec<bool> {
            self.app.set_typing(false);
            self.app.invoke_stop_typing();
            self.told()
        }
    }

    #[test]
    fn the_window_is_in_front_as_long_as_it_is_the_active_one() {
        let screen = Screen::new();
        assert!(!screen.app.get_in_front() && screen.told().is_empty(), "not before it is");
        assert_eq!(screen.activate(true), [true]);
        assert_eq!(screen.activate(false), [false]);
        assert_eq!(screen.activate(true), [true]);
    }

    #[test]
    fn typing_does_not_change_which_window_is_in_front() {
        let screen = Screen::new();
        screen.activate(true);
        assert!(screen.type_something().is_empty());
        assert!(screen.end_typing().is_empty());
        screen.type_something();
        assert_eq!(screen.activate(false), [false]);
        assert_eq!(screen.activate(true), [true], "such as after Steam's keyboard");
        assert!(screen.end_typing().is_empty());
        assert_eq!(screen.activate(false), [false]);
    }

    #[test]
    fn a_controller_cannot_bring_a_window_in_the_background_to_the_front() {
        let screen = Screen::new();
        for _ in 0..2 {
            assert!(screen.type_something().is_empty());
            assert!(screen.end_typing().is_empty());
            assert!(!screen.app.get_in_front());
            // The next time it was active before.
            screen.activate(true);
            screen.activate(false);
        }
        screen.type_something();
        screen.end_typing();
        assert_eq!(screen.activate(true), [true]);
    }

    #[test]
    fn only_the_window_in_front_gets_keys() {
        // Typing began while it was behind, and then it came to the front.
        let screen = Screen::new();
        screen.type_something();
        screen.activate(true);
        screen.app.window().dispatch_event(KeyPressed { text: "a".into() });
        assert!(screen.app.get_in_front());
    }

    #[test]
    fn presses_of_the_controller_are_meant_for_the_window_in_front() {
        let (screen, front) = (Screen::new(), Front::default());
        let is_meant = || is_meant_for(&screen.app, &front);
        assert!(is_meant(), "nobody knows yet");
        screen.activate(false);
        assert!(is_meant(), "some systems say this of a new window");
        for _ in 0..2 {
            // It counts before the window has told anyone about the change.
            screen.app.window().dispatch_event(WindowActiveChanged(true));
            assert!(is_meant());
            screen.app.window().dispatch_event(WindowActiveChanged(false));
            assert!(!is_meant());
        }
    }

    #[test]
    fn typing_never_takes_the_controller_away_from_the_window_in_front() {
        let (screen, front) = (Screen::new(), Front::default());
        let is_meant = || is_meant_for(&screen.app, &front);
        screen.activate(true);
        for _ in 0..2 {
            screen.type_something();
            assert!(is_meant());
            for text in ["\t", "a", "\t"] {
                screen.app.window().dispatch_event(KeyPressed { text: text.into() });
                screen.told();
                assert!(is_meant(), "after {text:?}");
            }
            for (x, y) in [(20.0, 20.0), (1000.0, 700.0), (1000.0, 200.0)] {
                let (position, button) = (slint::LogicalPosition::new(x, y), PointerEventButton::Left);
                screen.app.window().dispatch_event(PointerPressed { position, button });
                screen.app.window().dispatch_event(PointerReleased { position, button });
                screen.told();
                assert!(is_meant(), "after a click at {x}, {y}");
            }
            // Steam's keyboard, which may take the focus.
            screen.activate(false);
            assert!(!is_meant());
            screen.activate(true);
            assert!(is_meant());
            screen.end_typing();
            assert!(is_meant());
        }
    }
}
