//! Which DLC can go in with a game, for the page before installing.
//!
//! An install takes all it is asked for or fails. So what cannot go in has to be known before, with the reason, or it
//! would keep the game from being installed.

use super::read::{Contents, Setup};
use super::steps::names_in;
use machinecove_core::gog::{Bits, Language, Taken, Wants, shown};

/// Whether one DLC can go in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Fit {
    /// Why it cannot, whatever else goes in. A whole sentence.
    pub why_not: Option<String>,
    /// The size of its files.
    pub bytes: u64,
    /// The other DLC of which only one can go in.
    pub rivals: Vec<Rival>,
}

/// Another DLC that cannot go in together with this one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rival {
    /// Its place in the list of DLC.
    pub at: usize,
    /// The file that both have, with other contents. `None` if both are the same DLC.
    pub file: Option<String>,
}

/// Looks at each of these DLC beside the game, for this choice of language and bits.
pub fn fits(game: &Setup, addons: &[Setup], wants: &Wants) -> Vec<Fit> {
    let taken = game.files(wants).ok().and_then(|contents| taken_by(&contents));
    let looked = addons.iter().map(|addon| {
        let contents = contents_of(addon, wants)?;
        match taken.as_ref().and_then(|taken| clash(taken, &contents)) {
            Some(file) => Err(format!("It would replace \"{file}\" of the game with another file.")),
            None => Ok(contents),
        }
    });
    let looked: Vec<Result<Contents, String>> = looked.collect();
    let fit = |one: &Result<Contents, String>| Fit {
        why_not: one.as_ref().err().cloned(),
        bytes: one.as_ref().map_or(0, |contents| contents.files.iter().map(|file| file.size).sum()),
        rivals: Vec::new(),
    };
    let mut fits: Vec<Fit> = looked.iter().map(fit).collect();

    let usable =
        || looked.iter().zip(addons).enumerate().filter_map(|(at, (one, addon))| Some((at, one.as_ref().ok()?, addon)));
    let mut pairs = Vec::new();
    for (at, contents, addon) in usable() {
        // Only for one of them at a time, because the lists can be long.
        let Some(taken) = taken_by(contents) else { continue };
        for (other_at, other, other_addon) in usable().filter(|(other_at, ..)| *other_at > at) {
            if addon.id == other_addon.id {
                pairs.push((at, other_at, None));
            } else if let Some(file) = clash(&taken, other) {
                pairs.push((at, other_at, Some(file)));
            }
        }
    }
    for (one, other, file) in pairs {
        for (at, other) in [(one, other), (other, one)] {
            if let Some(fit) = fits.get_mut(at) {
                fit.rivals.push(Rival { at: other, file: file.clone() });
            }
        }
    }
    for fit in &mut fits {
        fit.rivals.sort_by_key(|rival| rival.at);
    }
    fits
}

/// What a DLC brings. An error if something in it is only for others: the user would miss that without a word.
fn contents_of(addon: &Setup, wants: &Wants) -> Result<Contents, String> {
    if !addon.has_language(&wants.language) {
        let name = Language::coded(&wants.language).map_or("this language", |language| language.name);
        return Err(format!("It has no files for {name}."));
    }
    if !addon.has_bits(wants.bits) {
        let bits = if wants.bits == Bits::B64 { 64 } else { 32 };
        return Err(format!("It has no files for {bits} bit."));
    }
    addon.files(wants).map_err(|refusal| refusal.to_string())
}

fn taken_by(contents: &Contents) -> Option<Taken> {
    Taken::by(names_in(contents), &contents.folders).ok()
}

fn clash(taken: &Taken, contents: &Contents) -> Option<String> {
    taken.clash(&names_in(contents), &contents.folders).map(|path| shown(&path))
}
