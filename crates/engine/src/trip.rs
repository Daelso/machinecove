//! Making a change from Gaming Mode. Steam is the whole screen there and cannot close, so a helper goes
//! to Desktop Mode, does the work, and comes back.

use crate::{Error, Result};
use std::time::Duration;

const LOOK_AGAIN: Duration = Duration::from_secs(1);
/// How long MachineCove's own window may take to close.
const WINDOW: u32 = 20;
const DESKTOP: u32 = 90;

pub trait Session {
    fn is_gaming(&self) -> Result<bool>;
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
            }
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
        fn game_running(&self) -> Result<bool> {
            Ok(self.now.get() < self.game_until)
        }
        fn desktop_ready(&self) -> Result<bool> {
            Ok(!self.gaming.get())
        }
        fn to_desktop(&self) -> Result<()> {
            self.log.borrow_mut().push("desktop");
            if self.desktop_works {
                self.goes_to.set(Some((self.now.get() + 3, false)));
            }
            Ok(())
        }
        fn to_gaming(&self) -> Result<()> {
            self.log.borrow_mut().push("gaming");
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

    #[test]
    fn on_the_desktop_it_only_works() {
        let s = Pretend::new(false);
        s.run(Ok("done".into())).unwrap();
        assert_eq!(*s.log.borrow(), ["work"]);
    }
}
