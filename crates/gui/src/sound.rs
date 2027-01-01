//! Short, quiet sounds for what the user does, and for how work ended.

mod mixer;
mod notes;

/// What is worth a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    Move,
    Choose,
    Back,
    On,
    Off,
    Done,
    Failed,
}
