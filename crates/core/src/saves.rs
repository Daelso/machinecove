//! Where games keep their saves: which files belong to a place, and what the Ludusavi list says about one.
//!
//! The list comes from the internet, so its paths are never trusted to stay inside a game's folders.

use crate::names::squash;
use serde::{Deserialize, Serialize};

/// The two folders of a game that saves can be in. Nothing outside them is ever touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Root {
    /// Drive C of the game's Proton data.
    Proton,
    /// The game's own folder.
    Game,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// Everything below this folder.
    Folder,
    /// Only the files directly in this folder.
    Loose,
    /// A path from the list, which may have wildcards. If it names a folder, everything below that.
    Pattern,
}

/// Somewhere a game keeps saves.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Place {
    pub root: Root,
    /// Below the root, with `/` between the names. Empty for the root itself.
    pub path: String,
    pub kind: Kind,
}

impl Place {
    /// Whether this file, given by its path below the same root, belongs here. As on Windows, capital and small
    /// letters are the same.
    pub fn covers(&self, file: &str) -> bool {
        let file: Vec<String> = parts(file).map(str::to_lowercase).collect();
        let own: Vec<String> = parts(&self.path).map(str::to_lowercase).collect();
        match self.kind {
            Kind::Folder => file.len() > own.len() && file.starts_with(&own),
            Kind::Loose => file.len() == own.len() + 1 && file.starts_with(&own),
            Kind::Pattern => {
                let own: Vec<Part> = own.iter().map(|p| Part::read(p)).collect();
                covers(&own, &file)
            }
        }
    }

    /// Whether a file somewhere below this folder could belong here, so that it is worth looking into.
    pub fn may_hold(&self, folder: &str) -> bool {
        let folder: Vec<String> = parts(folder).map(str::to_lowercase).collect();
        let own: Vec<String> = parts(&self.path).map(str::to_lowercase).collect();
        match self.kind {
            Kind::Folder => folder.starts_with(&own) || own.starts_with(&folder),
            Kind::Loose => own.starts_with(&folder),
            Kind::Pattern => {
                let own: Vec<Part> = own.iter().map(|p| Part::read(p)).collect();
                covers(&own, &folder) || leads_into(&own, &folder)
            }
        }
    }

    /// Whether this folder itself belongs here, so that it is kept even when it is empty.
    pub fn has_folder(&self, folder: &str) -> bool {
        let is_top = || folder.to_lowercase() == self.path.to_lowercase();
        self.kind != Kind::Loose && (self.covers(folder) || self.kind == Kind::Folder && is_top())
    }
}

fn parts(path: &str) -> impl Iterator<Item = &str> {
    path.split('/').filter(|p| !p.is_empty())
}

/// One name of a pattern.
enum Part {
    /// `**`: any number of folders.
    Any,
    Name(Vec<Sign>),
}

enum Sign {
    Letter(char),
    /// `?`
    One,
    /// `*`
    Many,
    /// `[a-z]`, or `[!a-z]` for everything else.
    Set {
        except: bool,
        ranges: Vec<(char, char)>,
    },
}

impl Part {
    fn read(text: &str) -> Self {
        if text == "**" {
            return Self::Any;
        }
        let mut signs = Vec::new();
        let mut rest = text;
        while let Some(c) = rest.chars().next() {
            let after = rest.get(c.len_utf8()..).unwrap_or_default();
            // A bracket that is never closed is an ordinary letter.
            if let Some((set, after)) = Some(after).filter(|_| c == '[').and_then(read_set) {
                signs.push(set);
                rest = after;
                continue;
            }
            signs.push(match c {
                '?' => Sign::One,
                '*' => Sign::Many,
                c => Sign::Letter(c),
            });
            rest = after;
        }
        Self::Name(signs)
    }

    fn is_plain(&self) -> bool {
        matches!(self, Self::Name(signs) if signs.iter().all(|s| matches!(s, Sign::Letter(_))))
    }

    /// Whether it says anything about the name, so that it does not fit everything.
    fn says_something(&self) -> bool {
        matches!(self, Self::Name(signs) if signs.iter().any(|s| matches!(s, Sign::Letter(c) if c.is_alphanumeric())))
    }

    fn fits(&self, name: &str) -> bool {
        let Self::Name(signs) = self else { return true };
        let name: Vec<char> = name.chars().collect();
        // Which beginnings of the name the signs so far can stand for. Never slow, whatever the pattern.
        let mut reached = vec![false; name.len() + 1];
        if let Some(first) = reached.first_mut() {
            *first = true;
        }
        for sign in signs {
            let mut next = vec![false; name.len() + 1];
            let mut open = false;
            for (i, slot) in next.iter_mut().enumerate() {
                let before = |i: usize| reached.get(i).copied().unwrap_or_default();
                *slot = match sign {
                    Sign::Many => {
                        open |= before(i);
                        open
                    }
                    one => i.checked_sub(1).is_some_and(|b| before(b) && name.get(b).is_some_and(|c| one.is(*c))),
                };
            }
            reached = next;
        }
        reached.last().copied().unwrap_or_default()
    }
}

impl Sign {
    fn is(&self, c: char) -> bool {
        match self {
            Self::Letter(l) => *l == c,
            Self::One | Self::Many => true,
            Self::Set { except, ranges } => ranges.iter().any(|(from, to)| (*from..=*to).contains(&c)) != *except,
        }
    }
}

/// Reads a set after its opening bracket, and gives what follows it.
fn read_set(text: &str) -> Option<(Sign, &str)> {
    let (except, inside) = text.strip_prefix('!').map_or((false, text), |rest| (true, rest));
    // A closing bracket in the first place belongs to the set.
    let first = inside.chars().next()?.len_utf8();
    let end = first + inside.get(first..)?.find(']')?;
    let set: Vec<char> = inside.get(..end)?.chars().collect();
    let mut ranges = Vec::new();
    let mut rest = set.as_slice();
    loop {
        rest = match rest {
            [from, '-', to, rest @ ..] => {
                ranges.push((*from, *to));
                rest
            }
            [one, rest @ ..] => {
                ranges.push((*one, *one));
                rest
            }
            [] => break,
        };
    }
    Some((Sign::Set { except, ranges }, inside.get(end + 1..)?))
}

/// Whether the pattern fits the file, or a folder that the file is in.
fn covers(pattern: &[Part], file: &[String]) -> bool {
    beginnings(pattern, file).last().is_some_and(|all| all.iter().skip(1).any(|r| *r))
}

/// Whether a beginning of the pattern fits this folder.
fn leads_into(pattern: &[Part], folder: &[String]) -> bool {
    beginnings(pattern, folder).iter().any(|r| r.last() == Some(&true))
}

/// For each beginning of the pattern, which beginnings of the path it fits.
fn beginnings(pattern: &[Part], path: &[String]) -> Vec<Vec<bool>> {
    let mut reached = vec![false; path.len() + 1];
    if let Some(first) = reached.first_mut() {
        *first = true;
    }
    let mut all = vec![reached.clone()];
    for part in pattern {
        let mut next = vec![false; path.len() + 1];
        let mut open = false;
        for (i, slot) in next.iter_mut().enumerate() {
            let before = |i: usize| reached.get(i).copied().unwrap_or_default();
            *slot = if let Part::Any = part {
                open |= before(i);
                open
            } else {
                i.checked_sub(1).is_some_and(|b| before(b) && path.get(b).is_some_and(|name| part.fits(name)))
            };
        }
        reached = next;
        all.push(reached.clone());
    }
    all
}

/// Whether this names something below a folder and can never lead out of it.
pub fn is_safe_path(path: &str) -> bool {
    path.split('/').all(|part| !matches!(part, "" | "." | "..") && !part.contains(['\\', '\0']))
}

const USER: &str = "users/steamuser";

/// Folders that many programs share. A place has to say more than that.
const SHARED: [&str; 11] = [
    "users/steamuser/AppData/Roaming",
    "users/steamuser/AppData/LocalLow",
    "users/steamuser/AppData/Local",
    "users/steamuser/AppData",
    "users/steamuser/Documents/My Games",
    "users/steamuser/Documents",
    "users/steamuser/Saved Games",
    "users/steamuser",
    "users/Public/Documents",
    "users/Public",
    "ProgramData",
];

/// What a path of the list means here. `None` if it is elsewhere, too wide, or makes no sense.
pub fn place_from_list(raw: &str) -> Option<Place> {
    let raw = raw.replace('\\', "/").replace("<storeUserId>", "*").replace("<osUserName>", "*");
    let (start, rest) = raw.trim_end_matches('/').split_once('/')?;
    let (root, start) = match start {
        "<base>" => (Root::Game, String::new()),
        "<home>" => (Root::Proton, format!("{USER}/")),
        "<winAppData>" => (Root::Proton, format!("{USER}/AppData/Roaming/")),
        "<winLocalAppData>" => (Root::Proton, format!("{USER}/AppData/Local/")),
        "<winLocalAppDataLow>" => (Root::Proton, format!("{USER}/AppData/LocalLow/")),
        "<winDocuments>" => (Root::Proton, format!("{USER}/Documents/")),
        "<winPublic>" => (Root::Proton, "users/Public/".into()),
        "<winProgramData>" => (Root::Proton, "ProgramData/".into()),
        _ => return None,
    };
    let path = format!("{start}{rest}");
    if !is_safe_path(&path) || rest.contains(['<', '>']) {
        return None;
    }
    let own: Vec<String> = parts(&path).map(str::to_lowercase).collect();
    let own: Vec<Part> = own.iter().map(|p| Part::read(p)).collect();
    let mut shared = 0;
    for folder in SHARED.iter().filter(|_| root == Root::Proton) {
        let names: Vec<String> = parts(folder).map(str::to_lowercase).collect();
        let same = own.iter().zip(&names).take_while(|(part, name)| part.fits(name));
        // `Sav*/x` means a shared folder too, only not in so many words.
        if same.clone().any(|(part, _)| !part.is_plain()) {
            return None;
        }
        if same.count() == names.len() {
            shared = shared.max(names.len());
        }
    }
    own.get(shared)?.says_something().then_some(Place { root, path, kind: Kind::Pattern })
}

/// One game of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub title: String,
    /// Its number in Steam's store.
    pub steam: Option<u32>,
    pub places: Vec<Place>,
    /// It keeps saves in the Windows registry, too or only.
    pub registry: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fit<'a> {
    One(&'a Listed),
    /// More than one game could be meant.
    Several,
    None,
}

/// Which game of the list this is: by the store game the user chose, or else by a title with the same letters
/// and digits.
pub fn fitting<'a>(list: &'a [Listed], title: &str, store: Option<u32>) -> Fit<'a> {
    let only = |fits: &dyn Fn(&Listed) -> bool| {
        let mut all = list.iter().filter(|l| fits(l));
        match (all.next(), all.next()) {
            (Some(one), None) => Fit::One(one),
            (Some(_), Some(_)) => Fit::Several,
            _ => Fit::None,
        }
    };
    if store.is_some() {
        let fit = only(&|l| l.steam == store);
        if fit != Fit::None {
            return fit;
        }
    }
    let title = squash(title);
    if title.is_empty() { Fit::None } else { only(&|l| squash(&l.title) == title) }
}
