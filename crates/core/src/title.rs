//! Turning folder names and version info into titles worth showing on a cover.

use crate::names::{Likeness, is_unsafe_to_show, likeness, squash, words};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Source {
    /// The program's own product name.
    Product,
    Folder,
    /// GOG's notes beside the game.
    Gog,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Title {
    pub text: String,
    pub source: Source,
    /// Why the title may be wrong, for the user to check.
    pub doubt: Option<String>,
}

/// Words that describe a download, not the game. Compared after [`squash`].
const TAGS: &[&str] = &[
    "gog", "itch", "itchio", "portable", "repack", "win", "win32", "win64", "windows", "pc", "x64", "x86", "64bit",
    "32bit", "drmfree", "english", "eng", "update", "hotfix", "proper", "release", "incl",
];

/// Product names left behind by engines, tools and templates. Compared after [`squash`].
const NOT_TITLES: &[&str] = &[
    "unrealengine",
    "unrealengine4",
    "unrealengine5",
    "ue4",
    "ue5",
    "bootstrappackagedgame",
    "unity",
    "unityplayer",
    "unityengine",
    "godot",
    "godotengine",
    "electron",
    "nwjs",
    "nodewebkit",
    "rpgmaker",
    "rgssplayer",
    "rpgrt",
    "gamemaker",
    "gamemakerstudio",
    "createdwithgamemakerstudio",
    "adventuregamestudio",
    "ags",
    "renpy",
    "python",
    "clickteamfusion",
    "multimediafusion",
    "adobeair",
    "flashplayer",
    "game",
    "thegame",
    "mygame",
    "newgame",
    "player",
    "application",
    "app",
    "launcher",
    "gamelauncher",
    "bootstrapper",
    "setup",
    "installer",
    "wrapper",
    "productname",
    "myproduct",
    "defaultcompany",
    "windowsapplication1",
    "consoleapplication1",
    "microsoftwindowsoperatingsystem",
    "quicksfv",
    "innosetup",
    "installshield",
    "dosbox",
    "scummvm",
    "main",
    "program",
    "client",
    "shipping",
];

/// The product name, tidied, if it says something about the game.
pub fn meaningful_product(raw: &str) -> Option<String> {
    let text: String = visible(raw).chars().filter(|c| !matches!(c, '™' | '®' | '©')).collect();
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let squashed = squash(&text);
    let junk = squashed.chars().count() < 2
        || squashed.chars().all(char::is_numeric)
        || text.to_lowercase().starts_with("todo")
        || text.to_lowercase().ends_with(".exe")
        || squashed.starts_with("rpgmaker")
        || NOT_TITLES.contains(&squashed.as_str());
    (!junk).then_some(text)
}

pub fn choose(folder: &str, product: Option<&str>) -> Title {
    let from_folder = clean_folder_name(folder);
    let title = |text: &str, source| Title { text: text.to_string(), source, doubt: None };
    let Some(product) = product.and_then(meaningful_product) else { return title(&from_folder, Source::Folder) };
    match likeness(&product, &from_folder) {
        // The same letters, but the folder has the spaces the program left out.
        Likeness::Same if from_folder.contains(' ') && !product.contains(' ') => title(&from_folder, Source::Folder),
        Likeness::None if !product.contains(' ') => Title {
            doubt: Some(format!("the game calls itself \"{product}\", which does not match the folder")),
            ..title(&from_folder, Source::Folder)
        },
        Likeness::None => Title {
            doubt: Some(format!("the folder is called \"{from_folder}\", which does not match the game's own name")),
            ..title(&product, Source::Product)
        },
        _ => title(&product, Source::Product),
    }
}

/// GOG's name for a game, if it has one.
pub fn from_gog(name: &str) -> Option<Title> {
    (!name.is_empty()).then(|| Title { text: name.into(), source: Source::Gog, doubt: None })
}

/// "Some.Game.v1.2-GROUP" becomes "Some Game".
pub fn clean_folder_name(raw: &str) -> String {
    let raw = visible(raw);
    let raw = raw.trim();
    if raw.is_empty() {
        return "Unnamed game".to_string();
    }
    let name = drop_tag_brackets(raw);
    let dotted = !name.contains(' ');
    let name = if dotted { drop_group_suffix(&name).to_string() } else { name };

    let name = match name.rsplit_once('-') {
        Some((before, tag)) if is_tag(tag) && !before.trim().is_empty() => before.to_string(),
        _ => name,
    };

    let mut tokens = tokens(&name, dotted);
    // A version, and everything after it, describes the download.
    let cut = tokens.iter().enumerate().skip(1).position(|(i, t)| {
        is_version(t, i + 1 == tokens.len())
            || (t.eq_ignore_ascii_case("build") && tokens.get(i + 1).is_some_and(|n| is_number(n)))
    });
    if let Some(at) = cut {
        tokens.truncate(at + 1);
    }
    while tokens.len() > 1 && tokens.last().is_some_and(|t| is_tag(t)) {
        tokens.pop();
    }

    let mut text = tokens.join(" ");
    if let [single] = tokens.as_slice() {
        text = split_joined_words(single);
    }
    if text == text.to_lowercase() {
        text = text.split(' ').map(capitalise).collect::<Vec<_>>().join(" ");
    }
    let text = text.trim_matches(|c: char| c.is_whitespace() || matches!(c, '-' | '_' | '.' | ','));
    if text.is_empty() { raw.trim().to_string() } else { text.to_string() }
}

/// The name with control codes and similar characters replaced by spaces.
fn visible(raw: &str) -> String {
    raw.chars().map(|c| if is_unsafe_to_show(c) { ' ' } else { c }).collect()
}

/// Splits a name into words. Without spaces, dots and underscores do that job, except inside numbers.
fn tokens(name: &str, dotted: bool) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let digit = |i: Option<usize>| i.and_then(|i| chars.get(i)).is_some_and(char::is_ascii_digit);
    let all_lower = name == name.to_lowercase();
    let spaced: String = chars
        .iter()
        .enumerate()
        .map(|(i, &c)| match c {
            '_' => ' ',
            '.' if dotted && !(digit(i.checked_sub(1)) && digit(Some(i + 1))) => ' ',
            '-' if dotted && all_lower => ' ',
            _ => c,
        })
        .collect();
    spaced.split_whitespace().filter(|t| *t != "-").map(str::to_string).collect()
}

/// Removes "[...]" always, and "(...)" when it only holds versions and download words.
fn drop_tag_brackets(raw: &str) -> String {
    let mut out = String::new();
    let mut rest = raw;
    while let Some(open) = rest.find(['[', '(', '{']) {
        let (before, from) = rest.split_at(open);
        let round = from.starts_with('(');
        let Some(close) = from.find([']', ')', '}']) else { break };
        let (group, after) = from.split_at(close + 1);
        let inner = group.get(1..group.len() - 1).unwrap_or_default();
        out.push_str(before);
        let tag = inner
            .split([' ', ',', '_', '+'])
            .filter(|t| !t.is_empty())
            .all(|t| is_tag(t) || is_version(t, true) || is_number(t));
        if round && !tag {
            out.push_str(group);
        } else {
            out.push(' ');
        }
        rest = after;
    }
    out.push_str(rest);
    let out = out.trim().to_string();
    if out.is_empty() { raw.trim().to_string() } else { out }
}

/// Dotted release names end in "-GROUP". A real title ending like "Spider-Man" is not all capitals.
fn drop_group_suffix(name: &str) -> &str {
    match name.rsplit_once('-') {
        Some((before, group))
            if before.contains(['.', '_'])
                && (2..=12).contains(&group.len())
                && group.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()) =>
        {
            before
        }
        _ => name,
    }
}

/// "v1", "v1.2b", "1.2.3", and "1.2" when it comes last.
fn is_version(token: &str, last: bool) -> bool {
    let bare = token.strip_prefix(['v', 'V']);
    let marked = bare.is_some();
    let body = bare.unwrap_or(token);
    let dots = body.matches('.').count();
    body.starts_with(|c: char| c.is_ascii_digit())
        && body.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
        && (marked || dots >= 2 || (dots == 1 && last))
}

/// A download word, or a language count such as "MULTi12".
fn is_tag(token: &str) -> bool {
    let t = squash(token);
    TAGS.contains(&t.as_str()) || t.strip_prefix("multi").is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
}

fn is_number(token: &str) -> bool {
    !token.is_empty() && token.chars().all(|c| c.is_ascii_digit())
}

/// "HollowKnight" to "Hollow Knight" and "Portal2" to "Portal 2". Leaves "FFRS" and "1000xRESIST".
fn split_joined_words(word: &str) -> String {
    if !word.starts_with(|c: char| c.is_ascii_uppercase()) || !word.chars().any(|c| c.is_ascii_lowercase()) {
        return word.to_string();
    }
    let chars: Vec<char> = word.chars().collect();
    let mut out = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|p| chars.get(p)).copied().unwrap_or('A');
        if before.is_lowercase() && (c.is_uppercase() || c.is_ascii_digit()) {
            out.push(' ');
        }
        out.push(c);
    }
    out
}

fn capitalise(word: &str) -> String {
    if !word.chars().all(char::is_alphabetic) {
        return word.to_string();
    }
    let mut chars = word.chars();
    chars.next().map(|c| c.to_uppercase().chain(chars).collect()).unwrap_or_default()
}

/// Whether two names share enough to be the same game. Used to spot moved folders.
pub fn same_game(a: &str, b: &str) -> bool {
    words(&clean_folder_name(a)) == words(&clean_folder_name(b))
}
