//! Steam's launch options for a game: a line such as `PROTON_LOG=1 %command% -windowed`.
//!
//! What stands before `%command%` is for the game's surroundings, what follows goes to the game itself. Without
//! `%command%`, everything goes to the game. The line is the only truth: a switch is on if its words are in it.

pub(crate) const COMMAND: &str = "%command%";
/// Longer than anybody types, and short enough for Steam.
const LONGEST: usize = 2000;

/// Something that can be turned on in the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    OldGraphics,
    DirectX11,
    Window,
    Mods,
    Log,
}

/// How a switch stands in a line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stand {
    On,
    Off,
    /// The line sets the same thing to another value, which is the user's own.
    Own,
}

enum Words {
    /// A setting before `%command%`.
    Setting(&'static str, &'static str),
    /// A word for the game itself.
    Argument(&'static str),
}

impl Switch {
    pub const ALL: [Self; 5] = [Self::OldGraphics, Self::DirectX11, Self::Window, Self::Mods, Self::Log];

    fn words(self) -> Words {
        match self {
            // Both are in Proton's own README.
            Self::OldGraphics => Words::Setting("PROTON_USE_WINED3D", "1"),
            Self::Log => Words::Setting("PROTON_LOG", "1"),
            Self::DirectX11 => Words::Argument("-dx11"),
            Self::Window => Words::Argument("-windowed"),
            // The files that mod loaders put next to a game. Without such a file, Windows' own is used as before.
            Self::Mods => Words::Setting("WINEDLLOVERRIDES", "winhttp,version,winmm,dinput8=n,b"),
        }
    }

    /// `None` if the line is one that switches cannot safely change.
    pub fn stand(self, line: &str) -> Option<Stand> {
        let line = Line::read(line)?;
        Some(match self.words() {
            Words::Argument(word) => {
                if line.arguments().any(|w| w.eq_ignore_ascii_case(word)) {
                    Stand::On
                } else {
                    Stand::Off
                }
            }
            Words::Setting(name, value) => {
                // The last one counts.
                match line.settings().rev().filter_map(|w| w.split_once('=')).find(|(n, _)| *n == name) {
                    Some((_, v)) if unquoted(v) == value => Stand::On,
                    Some(_) => Stand::Own,
                    None => Stand::Off,
                }
            }
        })
    }

    /// The line with this switch turned over. `None` if that cannot be done.
    pub fn turned(self, line: &str) -> Option<String> {
        let stand = self.stand(line)?;
        let read = Line::read(line)?;
        let line = line.trim();
        Some(match (stand, self.words()) {
            (Stand::Own, _) => return None,
            (Stand::Off, Words::Argument(word)) => format!("{line} {word}").trim_start().to_string(),
            (Stand::Off, Words::Setting(name, value)) => {
                let rest = if read.command.is_some() { line.to_string() } else { format!("{COMMAND} {line}") };
                format!("{name}={value} {rest}").trim_end().to_string()
            }
            (Stand::On, Words::Argument(word)) => {
                let from = read.command.map_or(0, |at| at + 1);
                read.without(|at, w| at >= from && w.eq_ignore_ascii_case(word))
            }
            (Stand::On, Words::Setting(name, _)) => {
                let to = read.command.unwrap_or(0);
                read.without(|at, w| at < to && w.split_once('=').is_some_and(|(n, _)| n == name))
            }
        })
    }
}

/// A line taken apart at its spaces, but not at those inside quotes.
struct Line<'a> {
    words: Vec<&'a str>,
    /// Which of the words is `%command%`.
    command: Option<usize>,
}

impl<'a> Line<'a> {
    fn read(line: &'a str) -> Option<Self> {
        let words = split(line.trim())?;
        let command = words.iter().position(|w| unquoted(w) == COMMAND);
        // Inside other text, such as a script, nobody can say what belongs where.
        let unclear = words.iter().enumerate().any(|(at, w)| w.contains(COMMAND) && Some(at) != command);
        (!unclear).then_some(Self { words, command })
    }

    fn settings(&self) -> impl DoubleEndedIterator<Item = &'a str> {
        self.words.iter().take(self.command.unwrap_or(0)).copied()
    }

    fn arguments(&self) -> impl Iterator<Item = &'a str> {
        self.words.iter().skip(self.command.map_or(0, |at| at + 1)).copied()
    }

    /// `%command%` on its own at the start says nothing, so it goes too.
    fn without(&self, goes: impl Fn(usize, &str) -> bool) -> String {
        let left: Vec<&str> = self.words.iter().enumerate().filter(|(at, w)| !goes(*at, w)).map(|(_, w)| *w).collect();
        match left.split_first() {
            Some((first, rest)) if *first == COMMAND => rest.join(" "),
            _ => left.join(" "),
        }
    }
}

/// `None` if a quote is not closed, or if the line runs more than one program: a word could then reach the wrong one.
fn split(line: &str) -> Option<Vec<&str>> {
    let (mut words, mut start, mut quote, mut escaped) = (Vec::new(), None, None, false);
    for (at, c) in line.char_indices() {
        if c.is_whitespace() && quote.is_none() && !escaped {
            words.extend(start.take().and_then(|from: usize| line.get(from..at)));
            continue;
        }
        let is_first = start.is_none();
        start.get_or_insert(at);
        let is_plain = quote.is_none() && !escaped;
        if is_plain && (matches!(c, '|' | '&' | ';' | '<' | '>' | '(' | ')' | '`') || c == '#' && is_first) {
            return None;
        }
        if escaped {
            escaped = false;
        } else if c == '\\' && quote != Some('\'') {
            escaped = true;
        } else if quote == Some(c) {
            quote = None;
        } else if quote.is_none() && matches!(c, '"' | '\'') {
            quote = Some(c);
        }
    }
    words.extend(start.and_then(|from| line.get(from..)));
    (quote.is_none() && !escaped).then_some(words)
}

fn unquoted(word: &str) -> &str {
    let inside = |q: char| word.strip_prefix(q).and_then(|w| w.strip_suffix(q));
    inside('"').or_else(|| inside('\'')).unwrap_or(word)
}

/// What the user typed or pasted, as one line. Characters that cannot be seen are left out.
pub fn tidied(typed: &str) -> String {
    let seen = typed.chars().map(|c| if c.is_whitespace() { ' ' } else { c });
    let line: String = seen.filter(|c| !crate::names::is_unsafe_to_show(*c)).collect();
    line.trim().chars().take(LONGEST).collect::<String>().trim_end().to_string()
}
