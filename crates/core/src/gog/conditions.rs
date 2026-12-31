//! Who gets a file: GOG's own condition, and the fields Inno Setup has for the same purpose.

use super::calls::Call;
use super::languages::Language;
use super::shown;
use crate::{Error, Result};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bits {
    B32,
    B64,
}

/// What the user gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Wants {
    /// GOG's code, such as `en-US`.
    pub language: String,
    pub bits: Bits,
}

/// When a file or folder is installed. It is, if none of the limits is against it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Condition(Vec<Limit>);

#[derive(Debug, Clone, PartialEq, Eq)]
enum Limit {
    /// Such as "only for Windows XP".
    Nobody,
    Only(Group),
    Not(Group),
}

/// `None` stands for all of them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Group {
    languages: Option<Vec<&'static Language>>,
    bits: Option<Bits>,
}

impl Group {
    fn has(&self, language: &str, bits: Bits) -> bool {
        self.languages.as_ref().is_none_or(|all| all.iter().any(|l| l.code.eq_ignore_ascii_case(language)))
            && self.bits.is_none_or(|b| b == bits)
    }
}

impl Condition {
    pub fn meets(&self, wants: &Wants) -> bool {
        self.lets(&wants.language, wants.bits)
    }

    fn lets(&self, language: &str, bits: Bits) -> bool {
        self.0.iter().all(|limit| match limit {
            Limit::Nobody => false,
            Limit::Only(group) => group.has(language, bits),
            Limit::Not(group) => !group.has(language, bits),
        })
    }

    /// GOG's codes of the languages that make a difference here. None if there are none.
    pub fn languages(&self) -> impl Iterator<Item = &'static str> + '_ {
        let groups = self.0.iter().filter_map(|limit| match limit {
            Limit::Nobody => None,
            Limit::Only(group) | Limit::Not(group) => group.languages.as_ref(),
        });
        groups.flatten().map(|language| language.code)
    }

    /// The bits this is limited to, in whatever language. `None` if both get it, or nobody does.
    pub fn only_for(&self) -> Option<Bits> {
        // The empty text stands for every language that is not named.
        let get = |bits| self.languages().chain([""]).any(|language| self.lets(language, bits));
        match (get(Bits::B32), get(Bits::B64)) {
            (true, false) => Some(Bits::B32),
            (false, true) => Some(Bits::B64),
            _ => None,
        }
    }
}

/// Reads a `Check`: `check_if_install('<languages>','<bits>','<windows>')` or `isWinXP`, with or without `not`.
pub fn condition(check: Option<&str>) -> Result<Condition> {
    let text = check.unwrap_or_default().trim();
    if text.is_empty() {
        return Ok(Condition::default());
    }
    let (not, rest) = match text.split_once(char::is_whitespace) {
        Some((word, rest)) if word.eq_ignore_ascii_case("not") => (true, rest.trim()),
        _ => (false, text),
    };
    let limit = if rest.eq_ignore_ascii_case("isWinXP") {
        // Proton is Windows 10.
        (!not).then_some(Limit::Nobody)
    } else {
        let group = group(rest).ok_or_else(|| unknown("condition", text))?;
        Some(if not { Limit::Not(group) } else { Limit::Only(group) })
    };
    Ok(Condition(limit.into_iter().collect()))
}

fn unknown(what: &str, text: &str) -> Error {
    Error::new(format!("it has a {what} that MachineCove does not know: {}", shown(text)))
}

fn group(text: &str) -> Option<Group> {
    let (name, mut call) = Call::open(text)?;
    if !name.eq_ignore_ascii_case("check_if_install") {
        return None;
    }
    let languages = call.text()?;
    call.comma()?;
    let bits = call.text()?;
    call.comma()?;
    let windows = call.text()?;
    call.end()?;

    let languages = match languages.as_str() {
        "" => None,
        list => Some(different(items(list).map(Language::coded))?),
    };
    let (mut on_32, mut on_64) = (bits.is_empty(), bits.is_empty());
    if !bits.is_empty() {
        for item in items(&bits) {
            match item {
                "32" => on_32 = true,
                "64" => on_64 = true,
                _ => return None,
            }
        }
    }
    // Only an empty text was ever seen for the version of Windows.
    windows.is_empty().then_some(Group { languages, bits: only(on_32, on_64) })
}

/// The items of a list in which `#` follows each of them.
fn items(list: &str) -> impl Iterator<Item = &str> {
    list.strip_suffix('#').unwrap_or(list).split('#')
}

/// Every language once, however often a list names it. `None` if one is not known.
fn different(languages: impl Iterator<Item = Option<&'static Language>>) -> Option<Vec<&'static Language>> {
    let mut all = Vec::new();
    for language in languages {
        let language = language?;
        if !all.contains(&language) {
            all.push(language);
        }
    }
    Some(all)
}

fn only(on_32: bool, on_64: bool) -> Option<Bits> {
    match (on_32, on_64) {
        (true, false) => Some(Bits::B32),
        (false, true) => Some(Bits::B64),
        _ => None,
    }
}

/// The fields of a file or folder that say when it is installed. An empty text is a field that is not set.
#[derive(Debug, Clone, Copy, Default)]
pub struct When<'a> {
    pub check: &'a str,
    /// The installer's own names, such as `english french`.
    pub languages: &'a str,
    pub components: &'a str,
    pub tasks: &'a str,
    pub bits_32: bool,
    pub bits_64: bool,
    /// It is for versions of Windows that Windows 10 is not among.
    pub other_windows: bool,
}

/// A way to install, such as "full". The first one is the usual one.
#[derive(Debug, Clone, Copy)]
pub struct SetupType<'a> {
    pub name: &'a str,
    /// It has a condition of its own.
    pub unclear: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SetupComponent<'a> {
    pub name: &'a str,
    /// The types it belongs to, with commas between them.
    pub types: &'a str,
    /// It has a condition of its own, or is one of several that exclude each other.
    pub unclear: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct SetupTask<'a> {
    pub name: &'a str,
    /// The components it belongs to. Empty if it is always offered.
    pub components: &'a str,
    pub ticked: bool,
    /// It has a condition of its own, or is one of several that exclude each other.
    pub unclear: bool,
}

/// What an installer takes if the user changes nothing, and what its languages are.
#[derive(Debug, Clone)]
pub struct Choices {
    languages: HashMap<String, Option<&'static Language>>,
    components: HashMap<String, Option<bool>>,
    tasks: HashMap<String, Option<bool>>,
}

impl Choices {
    /// `languages` are the installer's names for them, with Windows' numbers.
    pub fn new(
        languages: &[(&str, u32)],
        types: &[SetupType],
        components: &[SetupComponent],
        tasks: &[SetupTask],
    ) -> Self {
        let usual = types.first().filter(|t| !t.unclear);
        let components = by_name(components.iter().map(|c| {
            let taken = usual.map(|t| c.types.split([',', ' ']).any(|name| name.eq_ignore_ascii_case(t.name)));
            (c.name, taken.filter(|_| !c.unclear && stands_alone(c.name)))
        }));
        let tasks = by_name(tasks.iter().map(|t| {
            let offered = if t.components.is_empty() { Some(true) } else { any(t.components, &components) };
            (t.name, offered.map(|o| o && t.ticked).filter(|_| !t.unclear && stands_alone(t.name)))
        }));
        let languages = by_name(languages.iter().map(|(name, number)| (*name, Language::numbered(*number))));
        Self { languages, components, tasks }
    }

    /// All fields together. An error if one of them is not understood, whatever the others say.
    pub fn condition(&self, when: &When) -> Result<Condition> {
        let mut condition = condition(Some(when.check))?;
        if !when.languages.trim().is_empty() {
            let languages = when.languages.split_whitespace();
            let languages =
                different(languages.map(|name| self.languages.get(&name.to_lowercase()).copied().flatten()))
                    .ok_or_else(|| unknown("language", when.languages))?;
            condition.0.push(Limit::Only(Group { languages: Some(languages), bits: None }));
        }
        if let Some(bits) = only(when.bits_32, when.bits_64) {
            condition.0.push(Limit::Only(Group { languages: None, bits: Some(bits) }));
        }
        let mut taken = !when.other_windows;
        for (what, names, known) in
            [("component", when.components, &self.components), ("task", when.tasks, &self.tasks)]
        {
            if !names.trim().is_empty() {
                taken &= any(names, known).ok_or_else(|| unknown(what, names))?;
            }
        }
        if !taken {
            condition.0.push(Limit::Nobody);
        }
        Ok(condition)
    }
}

/// A box below another one, `game\music`, also depends on that one. No installer of GOG's has any.
fn stands_alone(name: &str) -> bool {
    !name.contains(['\\', '/'])
}

/// Whether one of the names is taken. `None` if one is not known, which includes words such as `and` and `not`.
fn any(names: &str, known: &HashMap<String, Option<bool>>) -> Option<bool> {
    names.split_whitespace().try_fold(false, |any, name| Some(any | known.get(&name.to_lowercase()).copied()??))
}

/// By their names in small letters. A name that stands for two different things is not understood.
fn by_name<'a, T: PartialEq>(all: impl Iterator<Item = (&'a str, Option<T>)>) -> HashMap<String, Option<T>> {
    let mut names = HashMap::new();
    for (name, value) in all {
        let is_other = names.get(&name.to_lowercase()).is_some_and(|before| *before != value);
        names.insert(name.to_lowercase(), value.filter(|_| !is_other));
    }
    names
}
