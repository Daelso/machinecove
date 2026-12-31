//! The user's own SteamGridDB key. It arrives as a text file, because typing it with a controller is no fun.

use crate::art::griddb::GridDb;
use crate::web::{Download, Trouble};
use crate::{Error, Result, files};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};

/// What the user calls the file. Windows may add a second ending without showing it.
pub const FILE: &str = "steamgriddb.txt";
const LONGEST: u64 = 1024;

/// Never shown, not even in errors.
#[derive(Clone, PartialEq, Eq)]
pub struct Key(String);

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(hidden)")
    }
}

impl Key {
    /// The key in a text file, or `None` if the file holds something else.
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let text = match bytes.strip_prefix(&[0xff, 0xfe]) {
            // What Windows calls "Unicode".
            Some(wide) => {
                let units = wide.chunks_exact(2).filter_map(|p| Some(u16::from_le_bytes(p.try_into().ok()?)));
                char::decode_utf16(units).collect::<std::result::Result<String, _>>().ok()?
            }
            None => std::str::from_utf8(bytes).ok()?.to_string(),
        };
        let key = text.trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}' || c == '"');
        let fits =
            (16..=128).contains(&key.len()) && key.chars().all(|c| c.is_ascii_alphanumeric() || "-_".contains(c));
        fits.then(|| Self(key.to_string()))
    }

    pub(crate) fn secret(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Adopted {
    Yes,
    NoFile,
    NotAKey,
}

/// Where the key is kept, and where the user puts a new one.
#[derive(Debug, Clone)]
pub struct Keyring {
    kept: PathBuf,
    home: PathBuf,
}

impl Keyring {
    pub fn new(data: &Path, home: &Path) -> Self {
        Self { kept: file(data), home: home.to_path_buf() }
    }

    pub fn key(&self) -> Option<Key> {
        kept_in(&self.kept)
    }

    fn dropped(&self) -> Option<PathBuf> {
        let names = [FILE.to_string(), format!("{FILE}.txt")];
        let mut all: Vec<PathBuf> = std::fs::read_dir(&self.home)
            .ok()?
            .flatten()
            .filter(|e| e.file_name().to_str().is_some_and(|n| names.contains(&n.to_lowercase())))
            .map(|e| e.path())
            .collect();
        all.sort();
        all.into_iter().next()
    }

    pub fn is_dropped(&self) -> bool {
        self.dropped().is_some()
    }

    /// Takes in the key from the user's text file if SteamGridDB accepts it, and then deletes that file, so
    /// that the key does not lie around for others to read.
    pub fn adopt(&self, web: &dyn Download) -> std::result::Result<Adopted, Trouble> {
        let Some(file) = self.dropped() else { return Ok(Adopted::NoFile) };
        let Some(key) = short(&file).and_then(|b| Key::parse(&b)) else { return Ok(Adopted::NotAKey) };
        GridDb { web, key: &key }.games("Portal")?;
        let other = |e: Error| Trouble::Other(e.to_string());
        files::replace(&self.kept, key.secret().as_bytes()).map_err(other)?;
        files::put_back(&file, None).map_err(other)?;
        Ok(Adopted::Yes)
    }

    pub fn forget(&self) -> Result<()> {
        files::put_back(&self.kept, None)
    }
}

/// Where MachineCove keeps the key among its own files.
pub(crate) fn file(data: &Path) -> PathBuf {
    data.join("steamgriddb.key")
}

pub(crate) fn kept_in(file: &Path) -> Option<Key> {
    Key::parse(&short(file)?)
}

/// A small ordinary file's contents.
fn short(path: &Path) -> Option<Vec<u8>> {
    if !path.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(LONGEST + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= LONGEST).then_some(bytes)
}
