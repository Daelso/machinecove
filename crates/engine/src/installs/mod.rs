//! Installing GOG games from their offline installers. An installer is only ever read, never run.

pub mod read;

use std::sync::Once;
use std::thread;

/// The name of the threads that work on installers.
const READER: &str = "installer reader";
/// As much as a program's first thread has.
const STACK: usize = 8 * 1024 * 1024;

/// Does work with the library that reads installers, in a thread of its own. `None` if it panics.
///
/// Nothing of ours that has to be seen when it fails belongs in here.
pub(crate) fn guarded<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    hush();
    thread::scope(|scope| {
        let reader = thread::Builder::new().name(READER.into()).stack_size(STACK);
        reader.spawn_scoped(scope, work).ok()?.join().ok()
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
