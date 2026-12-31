//! Backing up and restoring the saves of games. Steam's own files are the business of [`crate::backup`].

pub mod list;
pub mod look;
pub mod restore;
pub mod store;
mod tree;

use crate::Result;

/// What is about to happen. Sizes are in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Looking,
    Copying { done: u64, all: u64 },
    Checking { done: u64, all: u64 },
    Unpacking { done: u64, all: u64 },
    Swapping,
    PuttingBack,
    CleaningUp,
}

impl Step {
    /// Whether the user may still change their mind.
    pub fn can_stop(self) -> bool {
        !matches!(self, Self::Swapping | Self::PuttingBack | Self::CleaningUp)
    }
}

/// Hears of every step before it is taken, for the user and for Cancel. An error stops the work right there.
pub trait Watch {
    fn step(&self, step: Step) -> Result<()>;
}

/// Lies in a game's folder while saves are being restored. It never counts as a save.
const WORK_FOLDER: &str = ".machinecove-restore-";
