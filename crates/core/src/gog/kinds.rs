//! What each entry of an installer is: a file of the game, a part of Windows, or something for the installer itself.

use super::{part, safe_path, shown, size};
use crate::{Error, Result};

/// One entry of the installer's list of files, as far as it says what the file is.
#[derive(Debug, Clone, Copy)]
pub struct Entry<'a> {
    pub destination: Option<&'a str>,
    /// `BeforeInstall` and `AfterInstall`.
    pub before: Option<&'a str>,
    pub after: Option<&'a str>,
    /// Whether the installer has any contents for it.
    pub has_contents: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    /// A file of the game, whole or as the first of its parts. The path is below the game's folder and safe.
    Game(String),
    /// The next part of the file before it, whatever kind that is.
    NextPart,
    /// Something Windows needs, whole or as the first of its parts. [`super::windows_part`] tells how much it matters.
    WindowsPart(String),
    /// Only for the installer, or for GOG's own program.
    Own,
    /// A file that is not unpacked, so that it may be missing. The text is for the user.
    Elsewhere(String),
}

/// Pictures for GOG Galaxy. Every DLC brings another one under the same name.
const FOR_GALAXY: &str = "webcache.zip";
/// Where GOG puts what Windows needs.
pub(super) const FOR_WINDOWS: &str = "__redist";

/// An error if a file of the game might be lost, or would lie outside the game's folder.
pub fn kind(entry: &Entry) -> Result<Kind> {
    let filled = |text: &&str| !text.trim().is_empty();
    let (before, after) = (entry.before.filter(filled), entry.after.filter(filled));
    if before.is_none() && after.is_none() {
        return whole(entry);
    }
    // These calls name files that nothing else names, so a call that is not understood cannot be passed over.
    let not_understood = || {
        let text = before.or(after).unwrap_or_default();
        Error::new(format!("it has a file that MachineCove does not understand: {}", shown(text)))
    };
    let size = after.and_then(size).filter(|_| entry.has_contents).ok_or_else(not_understood)?;
    let Some(before) = before else { return Ok(Kind::NextPart) };
    let part = part(before).filter(|part| part.dependency == size.dependency).ok_or_else(not_understood)?;
    let path = safe_path(&part.path)?;
    Ok(match (part.dependency, below_app(path)) {
        (true, Kind::Game(path)) => Kind::WindowsPart(path),
        (_, kind) => kind,
    })
}

/// A file that is stored as it is.
fn whole(entry: &Entry) -> Result<Kind> {
    let Some(destination) = entry.destination else {
        // Every installer begins with its uninstaller, which has neither.
        return Ok(if entry.has_contents { Kind::Elsewhere("a file without a name".into()) } else { Kind::Own });
    };
    if below("{tmp}", destination).is_some() {
        return Ok(Kind::Own);
    }
    if let Some(path) = below("{commonappdata}", destination).and_then(|rest| safe_path(rest).ok())
        && path.split_once('/').is_some_and(|(first, _)| first.eq_ignore_ascii_case("GOG.com"))
    {
        return Ok(Kind::Own);
    }
    match below("{app}", destination).and_then(without_constants) {
        // Without contents, the file would have to lie beside the installer.
        Some(rest) if entry.has_contents => Ok(below_app(safe_path(&rest)?)),
        _ => Ok(Kind::Elsewhere(shown(destination))),
    }
}

/// Judges a safe path below the game's folder.
fn below_app(path: String) -> Kind {
    if path.eq_ignore_ascii_case(FOR_GALAXY) {
        return Kind::Own;
    }
    match path.split_once('/') {
        Some((first, rest)) if first.eq_ignore_ascii_case(FOR_WINDOWS) => Kind::WindowsPart(rest.into()),
        _ => Kind::Game(path),
    }
}

/// The path of a folder to make below the game's folder. `None` if there is nothing to make.
pub fn folder(destination: &str) -> Result<Option<String>> {
    let Some(rest) = below("{app}", destination).and_then(without_constants) else { return Ok(None) };
    let rest = rest.strip_suffix(['/', '\\']).unwrap_or(&rest);
    if rest.is_empty() {
        return Ok(None);
    }
    let path = safe_path(rest)?;
    let first = path.split('/').next().unwrap_or_default();
    Ok((!first.eq_ignore_ascii_case(FOR_WINDOWS)).then_some(path))
}

/// What follows one of the installer's own names for folders, without the slash between them.
pub(super) fn below<'a>(constant: &str, destination: &'a str) -> Option<&'a str> {
    let (start, rest) = destination.split_at_checked(constant.len())?;
    if !start.eq_ignore_ascii_case(constant) {
        return None;
    }
    if rest.is_empty() { Some(rest) } else { rest.strip_prefix(['/', '\\']) }
}

/// `None` if the path has another of the installer's names in it, such as `{code:Name}`. Two brackets stand for one.
fn without_constants(path: &str) -> Option<String> {
    (!path.replace("{{", "").contains('{')).then(|| path.replace("{{", "{"))
}
