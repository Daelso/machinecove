//! Making a change from Gaming Mode. Steam is the whole screen there and cannot close, so a helper goes
//! to Desktop Mode, does the work, and comes back.

use crate::{Error, Result};
use std::time::Duration;

const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How long MachineCove's own window may take to close.
const WINDOW: u32 = 20;
const DESKTOP: u32 = 90;
/// How long Steam must have been up in Gaming Mode before a trip may close it. SteamOS takes a session of
/// less than 60 seconds for a crash, and after three in a row it resets Steam, which then asks for its
/// first-time setup again. A longer session sets that count back to zero.
pub const SETTLED: Duration = Duration::from_secs(90);

pub trait Session {
    fn is_gaming(&self) -> Result<bool>;
    /// How long Steam has been up in Gaming Mode. Zero while it is not.
    fn gaming_for(&self) -> Result<Duration>;
    /// Includes MachineCove itself while Steam still sees it as a running game.
    fn game_running(&self) -> Result<bool>;
    /// Whether the desktop and Steam on it have finished starting.
    fn desktop_ready(&self) -> Result<bool>;
    fn to_desktop(&self) -> Result<()>;
    fn to_gaming(&self) -> Result<()>;
    fn wait(&self, time: Duration);
}

/// Runs `work` in Desktop Mode, and returns to Gaming Mode if that is where it began.
pub fn trip(session: &dyn Session, work: impl FnOnce() -> Result<String>) -> Result<String> {
    // Before looking for games, because one may be started meanwhile.
    if session.is_gaming()? && !becomes(session, SETTLED.as_secs() as u32, || Ok(session.gaming_for()? >= SETTLED))? {
        return Err(Error::new("Steam has only just started, so nothing was changed. Try again in two minutes."));
    }
    if !becomes(session, WINDOW, || session.game_running().map(|g| !g))? {
        return Err(Error::new("A game is running, so nothing was changed. Close it and try again."));
    }
    if !session.is_gaming()? {
        return work();
    }
    session.to_desktop()?;
    let result = match becomes(session, DESKTOP, || Ok(!session.is_gaming()? && session.desktop_ready()?)) {
        Ok(true) => work(),
        Ok(false) => Err(Error::new("Desktop Mode did not start, so nothing was changed.")),
        Err(e) => Err(e),
    };
    // Whatever happened, do not leave a couch without a controller-friendly screen.
    match (result, session.to_gaming()) {
        (result, Ok(())) => result,
        (Ok(done), Err(e)) => Ok(format!("{done} Returning to Gaming Mode failed: {e}")),
        (Err(first), Err(e)) => Err(Error::new(format!("{first} Returning to Gaming Mode failed too: {e}"))),
    }
}

fn becomes(session: &dyn Session, times: u32, test: impl Fn() -> Result<bool>) -> Result<bool> {
    for _ in 0..times {
        if test()? {
            return Ok(true);
        }
        session.wait(LOOK_AGAIN);
    }
    test()
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// Every wait is a second. Each change of mode takes three.
    struct Pretend {
        gaming: Cell<bool>,
        goes_to: Cell<Option<(u32, bool)>>,
        game_until: u32,
        now: Cell<u32>,
        desktop_works: bool,
        log: RefCell<Vec<&'static str>>,
        /// When Steam last started in Gaming Mode.
        began: Cell<u32>,
        short_sessions: Cell<u32>,
        repaired: Cell<bool>,
        steam_works: bool,
    }

    impl Pretend {
        fn new(gaming: bool) -> Self {
            Self {
                gaming: Cell::new(gaming),
                goes_to: Cell::new(None),
                game_until: 2,
                now: Cell::new(0),
                desktop_works: true,
                log: RefCell::new(vec![]),
                began: Cell::new(0),
                short_sessions: Cell::new(0),
                repaired: Cell::new(false),
                steam_works: true,
            }
        }
        /// What `steam-short-session-tracker` of SteamOS does when Steam stops and starts in Gaming Mode.
        fn steam_stops(&self) {
            let short = self.now.get() - self.began.get() < 60;
            self.short_sessions.set(if short { self.short_sessions.get() + 1 } else { 0 });
        }
        fn steam_starts(&self) {
            self.began.set(self.now.get());
            self.repaired.set(self.repaired.get() || self.short_sessions.get() >= 3);
        }
        fn run(&self, result: Result<String>) -> Result<String> {
            trip(self, || {
                assert!(!self.gaming.get() && self.now.get() >= self.game_until);
                self.log.borrow_mut().push("work");
                result
            })
        }
    }

    impl Session for Pretend {
        fn is_gaming(&self) -> Result<bool> {
            Ok(self.gaming.get())
        }
        fn gaming_for(&self) -> Result<Duration> {
            let up = if self.steam_works { self.now.get() - self.began.get() } else { 0 };
            Ok(Duration::from_secs(up.into()))
        }
        fn game_running(&self) -> Result<bool> {
            Ok(self.now.get() < self.game_until)
        }
        fn desktop_ready(&self) -> Result<bool> {
            Ok(!self.gaming.get())
        }
        fn to_desktop(&self) -> Result<()> {
            self.log.borrow_mut().push("desktop");
            if self.desktop_works {
                self.steam_stops();
                self.goes_to.set(Some((self.now.get() + 3, false)));
            }
            Ok(())
        }
        fn to_gaming(&self) -> Result<()> {
            self.log.borrow_mut().push("gaming");
            if !self.gaming.get() {
                self.goes_to.set(None);
                self.gaming.set(true);
                self.steam_starts();
            }
            Ok(())
        }
        fn wait(&self, _: Duration) {
            self.now.set(self.now.get() + 1);
            if let Some((when, gaming)) = self.goes_to.get()
                && self.now.get() >= when
            {
                self.gaming.set(gaming);
            }
        }
    }

    #[test]
    fn it_goes_works_and_returns() {
        let s = Pretend::new(true);
        assert_eq!(s.run(Ok("done".into())).unwrap(), "done");
        assert_eq!(*s.log.borrow(), ["desktop", "work", "gaming"]);
    }

    #[test]
    fn it_returns_when_the_work_or_the_desktop_fails() {
        let s = Pretend::new(true);
        assert_eq!(s.run(Err(Error::new("no"))).unwrap_err().0, "no");
        assert_eq!(*s.log.borrow(), ["desktop", "work", "gaming"]);
        let s = Pretend { desktop_works: false, ..Pretend::new(true) };
        assert!(s.run(Ok("done".into())).unwrap_err().0.contains("did not start"));
        assert_eq!(*s.log.borrow(), ["desktop", "gaming"]);
    }

    #[test]
    fn another_game_stops_it_before_anything_happens() {
        let s = Pretend { game_until: 9999, ..Pretend::new(true) };
        assert!(s.run(Ok("done".into())).is_err());
        assert!(s.log.borrow().is_empty());
    }

    /// Three short sessions in a row make SteamOS reset Steam, which then greets its user like a new one.
    #[test]
    fn many_trips_in_a_row_never_look_like_a_broken_steam() {
        let s = Pretend::new(true);
        s.short_sessions.set(2);
        for _ in 0..6 {
            s.run(Ok("done".into())).unwrap();
            assert_eq!(s.short_sessions.get(), 0);
        }
        assert!(!s.repaired.get());
    }

    #[test]
    fn a_steam_that_does_not_stay_up_is_left_alone() {
        let s = Pretend { steam_works: false, ..Pretend::new(true) };
        assert!(s.run(Ok("done".into())).unwrap_err().0.contains("only just started"));
        assert!(s.log.borrow().is_empty());
    }

    #[test]
    fn on_the_desktop_it_only_works() {
        let s = Pretend::new(false);
        s.run(Ok("done".into())).unwrap();
        assert!(s.now.get() < 5, "nothing to wait for on the desktop");
        assert_eq!(*s.log.borrow(), ["work"]);
    }
}
