//! The calls that say which file of the game a part belongs to, such as `before_install('<md5>', '<path>', 3)`.

/// The start of a file that is stored in parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Part {
    /// Of the whole file, in lower case.
    pub md5: String,
    /// As the installer writes it. [`super::kind`] checks it.
    pub path: String,
    /// How many parts the file has, this one included. They follow each other.
    pub count: usize,
    /// It is something Windows needs, and not a file of the game.
    pub dependency: bool,
}

/// The sizes of one part.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub packed: u64,
    pub unpacked: u64,
    pub dependency: bool,
}

/// Reads `before_install` and `before_install_dependency`.
pub fn part(text: &str) -> Option<Part> {
    let (name, mut call) = Call::open(text)?;
    let dependency = is_dependency(name, "before_install")?;
    let md5 = call.md5()?;
    call.comma()?;
    let path = call.text().filter(|path| !path.is_empty())?;
    call.comma()?;
    let count = usize::try_from(call.number()?).ok().filter(|count| *count > 0)?;
    call.end()?;
    Some(Part { md5, path, count, dependency })
}

/// Reads `after_install` and `after_install_dependency`.
pub fn size(text: &str) -> Option<Size> {
    let (name, mut call) = Call::open(text)?;
    let dependency = is_dependency(name, "after_install")?;
    // The checksum of this part. The one of the whole file says more.
    call.md5()?;
    call.comma()?;
    let packed = call.number()?;
    call.comma()?;
    let unpacked = call.number()?;
    call.end()?;
    Some(Size { packed, unpacked, dependency })
}

/// `None` if it is another call. The installer's language does not tell capitals from small letters.
fn is_dependency(name: &str, wanted: &str) -> Option<bool> {
    let (start, rest) = name.split_at_checked(wanted.len())?;
    if !start.eq_ignore_ascii_case(wanted) {
        return None;
    }
    if rest.is_empty() { Some(false) } else { rest.eq_ignore_ascii_case("_dependency").then_some(true) }
}

/// What is left to read of a call.
pub(super) struct Call<'a>(&'a str);

impl<'a> Call<'a> {
    /// The name of the call, and what follows its bracket.
    pub fn open(text: &'a str) -> Option<(&'a str, Self)> {
        let (name, rest) = text.trim().split_once('(')?;
        Some((name.trim_end(), Self(rest)))
    }

    /// A text between quotes. Two quotes inside it stand for one.
    pub fn text(&mut self) -> Option<String> {
        let mut rest = self.0.trim_start().strip_prefix('\'')?;
        let mut text = String::new();
        loop {
            let (before, after) = rest.split_once('\'')?;
            text.push_str(before);
            let Some(more) = after.strip_prefix('\'') else {
                self.0 = after;
                return Some(text);
            };
            text.push('\'');
            rest = more;
        }
    }

    fn md5(&mut self) -> Option<String> {
        let text = self.text()?;
        (text.len() == 32 && text.chars().all(|c| c.is_ascii_hexdigit())).then(|| text.to_ascii_lowercase())
    }

    fn number(&mut self) -> Option<u64> {
        let text = self.0.trim_start();
        let (digits, rest) = text.split_at(text.find(|c: char| !c.is_ascii_digit())?);
        self.0 = rest;
        digits.parse().ok()
    }

    pub fn comma(&mut self) -> Option<()> {
        self.0 = self.0.trim_start().strip_prefix(',')?;
        Some(())
    }

    pub fn end(self) -> Option<()> {
        (self.0.trim() == ")").then_some(())
    }
}
