//! Turns arguments written for Windows into ones for the shell that Steam starts games with.

use crate::launch::{COMMAND, tidied};

/// The same words, each quoted for a shell. `None` if that cannot be done safely, or if their meaning is not clear.
pub fn arguments_for_steam(windows: &str) -> Option<String> {
    let line = words(windows)?.iter().map(|word| quoted(word)).collect::<Vec<_>>().join(" ");
    // Steam puts the game where this stands, even between quotes.
    if line.contains(COMMAND) {
        return None;
    }
    // Control characters, strange spaces and the end of a very long line would not survive.
    (tidied(&line) == line).then_some(line)
}

/// Windows' rules: a backslash only counts before a double quote, where two stand for one, and one makes the quote a
/// letter.
fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let (mut in_quotes, mut backslashes) = (false, 0);
    let mut rest = text.chars().peekable();
    while let Some(c) = rest.next() {
        if c == '\\' {
            backslashes += 1;
            continue;
        }
        let before = std::mem::take(&mut backslashes);
        if c == '"' {
            let word = word.get_or_insert_default();
            word.extend(std::iter::repeat_n('\\', before / 2));
            if before % 2 == 1 {
                word.push('"');
            } else if in_quotes && rest.peek() == Some(&'"') {
                // Whether the quotes end here differs from program to program.
                return None;
            } else {
                in_quotes = !in_quotes;
            }
            continue;
        }
        if before > 0 {
            word.get_or_insert_default().extend(std::iter::repeat_n('\\', before));
        }
        if matches!(c, ' ' | '\t') && !in_quotes {
            words.extend(word.take());
        } else {
            word.get_or_insert_default().push(c);
        }
    }
    if backslashes > 0 {
        word.get_or_insert_default().extend(std::iter::repeat_n('\\', backslashes));
    }
    words.extend(word);
    Some(words)
}

fn quoted(word: &str) -> String {
    let is_plain =
        |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ',' | '/' | ':' | '=' | '+' | '@');
    if !word.is_empty() && word.chars().all(is_plain) {
        word.into()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}
