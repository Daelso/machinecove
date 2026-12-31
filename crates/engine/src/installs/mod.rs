//! Installing GOG games from their offline installers. An installer is only ever read, never run. It stays as it is,
//! unless the user wants it deleted after a checked install.

mod delete;
mod fit;
#[cfg(test)]
mod order;
pub mod read;
mod record;
mod settle;
mod steps;
pub mod unpack;

pub use fit::{Fit, Rival, fits};
pub use record::WORK_FOLDER;
pub use settle::{Case, Decision, Installed, Rest, Unsettled, WorkCopy};
pub use steps::{Done, Installs, Order, Outlook};

use crate::Result;
use std::sync::Once;
use std::thread;

/// The name of the threads that work on installers.
const READER: &str = "installer reader";
/// As much as a program's first thread has.
const STACK: usize = 8 * 1024 * 1024;

/// What is about to happen. Sizes are in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Checking,
    Unpacking {
        done: u64,
        all: u64,
        /// The number of the file at work, from one. Zero before the first one.
        file: usize,
        files: usize,
    },
    /// Waiting until all is on the drive.
    Writing,
    /// Reading the game back from the drive.
    Reading {
        done: u64,
        all: u64,
    },
    Placing,
    /// Removing what is not needed any more: an unfinished copy, or the installer.
    CleaningUp,
}

impl Step {
    /// Whether Cancel may stop the work here. While a game gets its place it may not. Clearing up is what Cancel leads
    /// to, or it comes after an install that counts already.
    pub fn can_stop(self) -> bool {
        !matches!(self, Self::Placing | Self::CleaningUp)
    }
}

/// Hears of every step before it is taken, for the user and for Cancel. An error stops the work right there, so Cancel
/// must only be one where [`Step::can_stop`] says so.
///
/// It is always called in the thread that asked for the work, and a panic in it is never caught.
pub trait Watch {
    fn step(&self, step: Step) -> Result<()>;
}

/// Does work with the library that reads installers, in a thread of its own. `None` if it panics.
///
/// Nothing of ours that has to be seen when it fails belongs in here.
pub(crate) fn guarded<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    guarded_beside(work, || ()).0
}

/// The same, with something of ours that goes on in this thread meanwhile. If that panics, the panic goes on here.
///
/// Either way this waits for the work to end. So `here` has to make it end before it leaves, also when it panics.
fn guarded_beside<T: Send, U>(work: impl FnOnce() -> T + Send, here: impl FnOnce() -> U) -> (Option<T>, U) {
    hush();
    thread::scope(|scope| {
        let reader = thread::Builder::new().name(READER.into()).stack_size(STACK).spawn_scoped(scope, work);
        let result = here();
        (reader.ok().and_then(|reader| reader.join().ok()), result)
    })
}

/// A panic over a damaged installer is not worth a message in the terminal. Those of all other threads are shown as
/// before.
fn hush() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let usual = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            if thread::current().name() != Some(READER) {
                usual(info);
            }
        }));
    });
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn a_panic_ends_only_the_work_that_was_guarded() {
        assert_eq!(guarded(|| 7), Some(7));
        assert_eq!(guarded(|| -> i32 { panic!("a damaged installer") }), None);
        assert_eq!(guarded(|| 8), Some(8));
    }
}
