//! Names for files and folders that are safe on every drive, and that lead nowhere else.

use super::shown;
use crate::names::is_unsafe_to_show;
use crate::{Error, Result};
use std::collections::HashMap;
use std::collections::hash_map::Entry;

const LONGEST_PART: usize = 255;
const LONGEST_PATH: usize = 2000;
/// Leaves room for " game" and " (GOG 2)" after the name.
const LONGEST_FOLDER_NAME: usize = 200;
const MOST_FOLDERS: usize = 100_000;

/// What Windows does not allow in a name, besides control characters. Both slashes separate names.
const NOT_ALLOWED: &[char] = &['<', '>', ':', '"', '|', '?', '*'];

/// Names that stand for devices in Windows, whatever follows after a dot.
const DEVICES: &[&str] = &["CON", "PRN", "AUX", "NUL", "CONIN$", "CONOUT$"];
const NUMBERED_DEVICES: &[&str] = &["COM", "LPT"];

/// The path with `/` between its parts, if every part is an ordinary name.
pub fn safe_path(raw: &str) -> Result<String> {
    let bad = |why: &str| Err(Error::new(format!("the name \"{}\" cannot be used: {why}", shown(raw))));
    if raw.len() > LONGEST_PATH {
        return bad("it is too long");
    }
    for part in raw.split(['/', '\\']) {
        if part.is_empty() {
            return bad("a part of it is empty");
        }
        if part.contains(|c: char| c.is_control() || NOT_ALLOWED.contains(&c)) {
            return bad("Windows does not allow one of its characters");
        }
        // This is also true for "." and "..".
        if part.ends_with(['.', ' ']) {
            return bad("a part of it ends with a dot or a space");
        }
        if is_device(part) {
            return bad("Windows keeps a part of it for itself");
        }
        if part.len() > LONGEST_PART {
            return bad("a part of it is too long");
        }
    }
    Ok(raw.replace('\\', "/"))
}

fn is_device(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    let numbered = |device: &&str| {
        stem.split_at_checked(device.len()).is_some_and(|(start, number)| {
            let mut digits = number.chars();
            start.eq_ignore_ascii_case(device)
                && matches!((digits.next(), digits.next()), (Some('1'..='9' | '¹' | '²' | '³'), None))
        })
    };
    DEVICES.iter().any(|device| stem.eq_ignore_ascii_case(device)) || NUMBERED_DEVICES.iter().any(numbered)
}

/// A name for a game's folder. Windows, every kind of drive and Steam's start line allow it.
pub fn folder_name(title: &str) -> String {
    let is_bad = |c| NOT_ALLOWED.contains(&c) || matches!(c, '/' | '\\' | '$' | '`') || is_unsafe_to_show(c);
    let kept = title.chars().filter(|c| !matches!(c, '®' | '™' | '©'));
    let text: String = kept.map(|c| if is_bad(c) { ' ' } else { c }).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut name = String::new();
    // A dot at the start would hide the folder.
    for c in text.trim_start_matches(['.', ' ']).chars() {
        if name.len() + c.len_utf8() > LONGEST_FOLDER_NAME {
            break;
        }
        name.push(c);
    }
    let name = name.trim_end_matches(['.', ' ']);
    if name.is_empty() {
        return "GOG game".into();
    }
    if is_device(name) {
        let (stem, rest) = name.split_at(name.find('.').unwrap_or(name.len()));
        return format!("{} game{rest}", stem.trim_end());
    }
    name.into()
}

/// A file to install. Its path comes from [`safe_path`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GameFile {
    pub path: String,
    pub size: u64,
    /// Any text that is the same only for the same contents.
    pub checksum: String,
}

/// Where everything goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    /// For each file its path. `None` if it is the same as one before it.
    pub files: Vec<Option<String>>,
    /// Folders to make that hold none of the files.
    pub folders: Vec<String>,
}

/// Makes names that differ only in capitals one name, spelled as it was first seen. Windows does the same.
///
/// An error if two different things would have the same name.
pub fn arrange(files: Vec<GameFile>, folders: &[String]) -> Result<Layout> {
    let mut names = Names::default();
    let mut layout = Layout { files: Vec::with_capacity(files.len()), folders: Vec::new() };
    for file in files {
        layout.files.push(names.add_file(file)?);
    }
    for folder in folders {
        let (_, path, is_new) = names.add_folder(folder)?;
        if is_new {
            layout.folders.push(path);
        }
    }
    Ok(layout)
}

/// The names of all that one installer brings, to compare them with those of others.
pub struct Taken(Names);

impl Taken {
    /// An error if these alone do not fit together.
    pub fn by(files: Vec<GameFile>, folders: &[String]) -> Result<Self> {
        let mut names = Names::default();
        for file in files {
            names.add_file(file)?;
        }
        for folder in folders {
            names.add_folder(folder)?;
        }
        Ok(Self(names))
    }

    /// The first of these files and folders that has the name of something else here.
    pub fn clash(&self, files: &[GameFile], folders: &[String]) -> Option<String> {
        let file = files.iter().find(|file| !self.0.has_room_for(&file.path, Some(file))).map(|file| &file.path);
        file.or_else(|| folders.iter().find(|folder| !self.0.has_room_for(folder, None))).cloned()
    }
}

/// All names so far. Each is kept under the number of the folder it is in, so that deep paths take no more memory.
#[derive(Default)]
struct Names {
    all: HashMap<(usize, String), Name>,
    folders: usize,
}

enum Name {
    Folder { number: usize, spelled: String },
    File { size: u64, checksum: String },
}

impl Name {
    /// Whether it is a file with the same contents.
    fn is_same_as(&self, file: &GameFile) -> bool {
        match self {
            Self::Folder { .. } => false,
            Self::File { size, checksum } => *size == file.size && (file.size == 0 || *checksum == file.checksum),
        }
    }
}

impl Names {
    /// Whether this file could be added, or this folder if there is none.
    fn has_room_for(&self, path: &str, file: Option<&GameFile>) -> bool {
        let (mut parent, mut parts) = (0, path.split('/').peekable());
        while let Some(part) = parts.next() {
            let file = file.filter(|_| parts.peek().is_none());
            match (self.all.get(&(parent, same_in_any_case(part))), file) {
                // Nothing below it can be here either.
                (None, _) => return true,
                (Some(name), Some(file)) => return name.is_same_as(file),
                (Some(Name::Folder { number, .. }), None) => parent = *number,
                (Some(Name::File { .. }), None) => return false,
            }
        }
        true
    }

    /// The folder's number, its path as it is spelled, and whether it is new.
    fn add_folder(&mut self, path: &str) -> Result<(usize, String, bool)> {
        let (mut parent, mut spelled_path, mut is_new) = (0, String::with_capacity(path.len()), false);
        for part in path.split('/') {
            let name = match self.all.entry((parent, same_in_any_case(part))) {
                Entry::Occupied(name) => name.into_mut(),
                Entry::Vacant(place) => {
                    self.folders += 1;
                    if self.folders > MOST_FOLDERS {
                        return Err(Error::new("it has too many folders"));
                    }
                    is_new = true;
                    place.insert(Name::Folder { number: self.folders, spelled: part.into() })
                }
            };
            let Name::Folder { number, spelled } = name else { return Err(clash(path)) };
            parent = *number;
            if !spelled_path.is_empty() {
                spelled_path.push('/');
            }
            spelled_path.push_str(spelled);
        }
        Ok((parent, spelled_path, is_new))
    }

    /// Its path, or `None` if the same file is there already.
    fn add_file(&mut self, file: GameFile) -> Result<Option<String>> {
        let (parent, path, last) = match file.path.rsplit_once('/') {
            Some((folder, last)) => {
                let (number, spelled, _) = self.add_folder(folder)?;
                (number, format!("{spelled}/{last}"), last)
            }
            None => (0, file.path.clone(), file.path.as_str()),
        };
        match self.all.entry((parent, same_in_any_case(last))) {
            Entry::Vacant(place) => {
                place.insert(Name::File { size: file.size, checksum: file.checksum });
                Ok(Some(path))
            }
            Entry::Occupied(name) if name.get().is_same_as(&file) => Ok(None),
            Entry::Occupied(_) => Err(clash(&file.path)),
        }
    }
}

fn clash(path: &str) -> Error {
    Error::new(format!("it has two different things called \"{}\"", shown(path)))
}

/// Two names are the same for Windows if this is. It compares them letter by letter, so "ß" is not "SS".
pub fn same_in_any_case(name: &str) -> String {
    let capital = |c: char| {
        let mut all = c.to_uppercase();
        match (all.next(), all.next()) {
            (Some(one), None) => one,
            _ => c,
        }
    };
    name.chars().map(capital).collect()
}
