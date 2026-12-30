//! Comparing names that people and programs spell differently.

/// Characters that act on the display instead of showing something: control codes, and marks that
/// reverse the reading direction. Names come from untrusted files, so these must not pass through.
pub fn is_unsafe_to_show(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The text with every such character written out, as in `\u{1b}`.
pub fn shown(s: &str) -> String {
    s.chars().fold(String::with_capacity(s.len()), |mut out, c| {
        if is_unsafe_to_show(c) {
            out.extend(c.escape_unicode())
        } else {
            out.push(c)
        }
        out
    })
}

/// Only letters and digits, in lower case: "Hollow_Knight" and "hollow knight" both give "hollowknight".
pub fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Splits on punctuation, on "aB" and "ABc" boundaries, and between a letter and a digit.
pub fn words(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut words = Vec::new();
    let mut word = String::new();
    for (i, &c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).and_then(|p| chars.get(p)).copied().unwrap_or(' ');
        let after = chars.get(i + 1).copied().unwrap_or(' ');
        let boundary = (before.is_lowercase() && c.is_uppercase())
            || (before.is_uppercase() && c.is_uppercase() && after.is_lowercase())
            || (before.is_alphabetic() && c.is_numeric())
            || (before.is_numeric() && c.is_alphabetic());
        if (!c.is_alphanumeric() || boundary) && !word.is_empty() {
            words.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Likeness {
    None,
    /// They share a word that carries meaning.
    Some,
    /// One contains the other, or is its initials.
    Close,
    Same,
}

pub fn likeness(a: &str, b: &str) -> Likeness {
    let (sa, sb) = (squash(a), squash(b));
    if sa.is_empty() || sb.is_empty() {
        return Likeness::None;
    }
    if sa == sb {
        return Likeness::Same;
    }
    let (short, long) = if sa.chars().count() <= sb.chars().count() { (&sa, &sb) } else { (&sb, &sa) };
    if short.chars().count() >= 4 && long.contains(short.as_str()) {
        return Likeness::Close;
    }
    let (wa, wb) = (words(a), words(b));
    if has_initials(&sa, &wb) || has_initials(&sb, &wa) {
        return Likeness::Close;
    }
    if wa.iter().any(|w| w.chars().count() >= 4 && wb.contains(w)) { Likeness::Some } else { Likeness::None }
}

/// "ffrs" for "Final Fantasy Resonance": the initials, give or take up to two extra letters.
fn has_initials(short: &str, words: &[String]) -> bool {
    let initials: String = words.iter().filter_map(|w| w.chars().next()).collect();
    let extra = short.chars().count().checked_sub(initials.chars().count());
    words.len() >= 2 && short.chars().count() >= 3 && short.starts_with(&initials) && extra.is_some_and(|n| n <= 2)
}
