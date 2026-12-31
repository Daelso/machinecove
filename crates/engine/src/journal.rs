//! What was done to the drive, in its order, for tests. No test can see a missing sync in any other way.

use std::cell::RefCell;

thread_local! {
    static DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn note(what: impl Into<String>) {
    DONE.with_borrow_mut(|done| done.push(what.into()));
}

/// Everything since the last time, on this thread.
pub fn take() -> Vec<String> {
    DONE.take()
}
