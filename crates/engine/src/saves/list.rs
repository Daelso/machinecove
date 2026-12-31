//! The list of save places that the Ludusavi project makes from PCGamingWiki. It is only fetched when the user wants
//! it, and it is never part of MachineCove. No game titles are sent anywhere.

use crate::web::{Download, Web};
use crate::{Error, Result, files};
use machinecove_core::saves::{Listed, place_from_list};
use saphyr_parser::{Event, Parser, StrInput};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const ADDRESS: &str =
    "https://raw.githubusercontent.com/mtkennerly/ludusavi-manifest/refs/heads/data/data/manifest.yaml";
const SITE: &str = "https://raw.githubusercontent.com/";
/// The real one has 18 MB.
const LARGEST: u64 = 40 * 1024 * 1024;
/// The real one has more than ten times as many. Something is wrong with a shorter one.
const FEWEST: usize = 1000;
const VERSION: u32 = 1;

/// The list as it is stored: only what matters here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    version: u32,
    /// In seconds since 1970.
    fetched: u64,
    pub games: Vec<Listed>,
}

impl List {
    /// `None` if it was never fetched.
    pub fn load(data: &Path) -> Result<Option<Self>> {
        let path = file(data);
        let Some(bytes) = files::read(&path)? else { return Ok(None) };
        let list = serde_json::from_slice::<Self>(&bytes).ok().filter(|l| l.version == VERSION);
        list.map(Some).ok_or_else(|| Error::at(&path, "the list of save places cannot be read. Get it again"))
    }

    pub fn time(&self) -> SystemTime {
        UNIX_EPOCH.checked_add(Duration::from_secs(self.fetched)).unwrap_or(UNIX_EPOCH)
    }
}

fn file(data: &Path) -> PathBuf {
    data.join("save-list.json")
}

/// The way to the site with the list, and to no other.
pub fn web() -> Web {
    // It is small, and the user waits for it.
    Web::only(&[SITE]).within(Duration::from_secs(120))
}

/// Fetches the list. The old one stays unless the new one is complete.
pub fn fetch(web: &dyn Download, data: &Path, now: SystemTime) -> Result<List> {
    let bytes =
        web.get(ADDRESS, LARGEST)?.ok_or_else(|| Error::new("the list of save places is not there any more"))?;
    let bad = |why: &str| Error::new(format!("the list of save places could not be used: {why}"));
    if bytes.len() as u64 > LARGEST {
        return Err(bad("it is too large"));
    }
    let games = trim(std::str::from_utf8(&bytes).map_err(|_| bad("it is not text"))?)?;
    if games.len() < FEWEST {
        return Err(bad("it is not complete"));
    }
    let list = List { version: VERSION, fetched: now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(), games };
    files::replace(&file(data), &serde_json::to_vec(&list).map_err(|e| bad(&e.to_string()))?)?;
    Ok(list)
}

pub fn forget(data: &Path) -> Result<()> {
    files::put_back(&file(data), None)
}

/// Reads the games with saves on Windows from the list. It is read piece by piece, because as a whole it would take
/// several hundred megabytes of memory.
pub fn trim(text: &str) -> Result<Vec<Listed>> {
    let mut reader = Reader(Parser::new_from_str(text));
    let mut games = Vec::new();
    loop {
        match reader.next()? {
            Event::StreamStart | Event::DocumentStart(_) => {}
            Event::MappingStart(..) => break,
            _ => return Err(strange()),
        }
    }
    while let Some(title) = reader.key()? {
        let mut game = Listed { title, steam: None, places: Vec::new(), registry: false };
        reader.map(|reader, key| match key {
            "files" => reader.map(|reader, path| {
                if reader.is_windows_save()? {
                    game.places.extend(place_from_list(path));
                }
                Ok(())
            }),
            "registry" => reader.map(|reader, _| {
                game.registry |= reader.is_windows_save()?;
                Ok(())
            }),
            "steam" => reader.map(|reader, key| {
                match reader.next()? {
                    Event::Scalar(id, ..) if key == "id" => game.steam = id.parse().ok(),
                    other => reader.skip(&other)?,
                }
                Ok(())
            }),
            _ => reader.skip_next(),
        })?;
        if game.registry || !game.places.is_empty() {
            games.push(game);
        }
    }
    Ok(games)
}

fn strange() -> Error {
    Error::new("the list of save places does not look as expected")
}

struct Reader<'a>(Parser<'a, StrInput<'a>>);

impl<'a> Reader<'a> {
    fn next(&mut self) -> Result<Event<'a>> {
        match self.0.next() {
            // They could make a small file unfold into a huge one, and the real list has none.
            Some(Ok((Event::Alias(_), _))) | None => Err(strange()),
            Some(Ok((event, _))) => Ok(event),
            Some(Err(e)) => Err(Error::new(format!("the list of save places cannot be read: {e}"))),
        }
    }

    /// The next key of a map, or `None` at its end.
    fn key(&mut self) -> Result<Option<String>> {
        match self.next()? {
            Event::Scalar(key, ..) => Ok(Some(key.into_owned())),
            Event::MappingEnd => Ok(None),
            _ => Err(strange()),
        }
    }

    /// Goes through a map. `each` has to read the complete value of every key.
    fn map(&mut self, mut each: impl FnMut(&mut Self, &str) -> Result<()>) -> Result<()> {
        if !matches!(self.next()?, Event::MappingStart(..)) {
            return Err(strange());
        }
        while let Some(key) = self.key()? {
            each(self, &key)?;
        }
        Ok(())
    }

    fn skip_next(&mut self) -> Result<()> {
        let first = self.next()?;
        self.skip(&first)
    }

    /// Passes over the rest of what this began.
    fn skip(&mut self, first: &Event) -> Result<()> {
        let depth = |event: &Event| match event {
            Event::MappingStart(..) | Event::SequenceStart(..) => 1,
            Event::MappingEnd | Event::SequenceEnd => -1,
            _ => 0,
        };
        let mut open = depth(first);
        while open > 0 {
            open += depth(&self.next()?);
        }
        Ok(())
    }

    /// Whether the details of a path say that it holds saves, and not only on other systems.
    fn is_windows_save(&mut self) -> Result<bool> {
        let (mut is_save, mut when) = (false, None);
        self.map(|reader, key| match key {
            "tags" => reader.sequence(|_, item| {
                is_save |= matches!(item, Event::Scalar(tag, ..) if tag == "save");
                Ok(())
            }),
            "when" => reader.sequence(|reader, item| {
                if !matches!(item, Event::MappingStart(..)) {
                    return Err(strange());
                }
                let mut fits = true;
                while let Some(key) = reader.key()? {
                    match reader.next()? {
                        Event::Scalar(os, ..) if key == "os" => fits = os == "windows",
                        other => reader.skip(&other)?,
                    }
                }
                when = Some(when.unwrap_or(false) || fits);
                Ok(())
            }),
            _ => reader.skip_next(),
        })?;
        Ok(is_save && when.unwrap_or(true))
    }

    /// Goes through a list. `each` gets the start of every item, and has to read the rest of it.
    fn sequence(&mut self, mut each: impl FnMut(&mut Self, Event<'a>) -> Result<()>) -> Result<()> {
        if !matches!(self.next()?, Event::SequenceStart(..)) {
            return Err(strange());
        }
        loop {
            match self.next()? {
                Event::SequenceEnd => return Ok(()),
                item => each(self, item)?,
            }
        }
    }
}
