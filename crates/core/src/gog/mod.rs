//! What GOG's offline installers and GOG's notes beside a game say.
//!
//! GOG does not describe any of this. The forms are those of real installers, together with two descriptions by others:
//! `src/cli/goggalaxy.cpp` of innoextract (zlib licence) and pull request 171 of russellbanks/inno (0BSD). The code is
//! our own.
//!
//! Every text comes from an untrusted file. What is not understood is an error or `None`, never a guess: a wrong guess
//! would leave out files of a game without a word.

mod calls;
mod conditions;
mod kinds;
mod languages;
mod names;

pub use calls::{Part, Size, part, size};
pub use conditions::{Bits, Choices, Condition, SetupComponent, SetupTask, SetupType, Wants, When, condition};
pub use kinds::{Entry, Kind, folder, kind};
pub use languages::Language;
pub use names::{GameFile, Layout, arrange, folder_name, safe_path};

/// Longer texts are cut before they are shown.
const LONGEST_SHOWN: usize = 120;

/// A text from an installer, safe to show and not too long.
fn shown(text: &str) -> String {
    let start: String = text.chars().take(LONGEST_SHOWN).collect();
    let rest = if start.len() < text.len() { "..." } else { "" };
    crate::names::shown(&start) + rest
}
