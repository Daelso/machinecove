//! Downloads from the internet.

use crate::key::Key;
use crate::{Error, Result};
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// The only places that pictures, and lists of pictures, are fetched from.
const PICTURES: [&str; 4] = [
    "https://api.steampowered.com/",
    "https://shared.akamai.steamstatic.com/",
    "https://www.steamgriddb.com/",
    "https://cdn2.steamgriddb.com/",
];

pub trait Download {
    /// The complete contents of `url`, which may be no longer than `limit`. `None` if there is no such file.
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>>;

    /// The same, for a site that wants to see a key.
    fn ask(&self, _url: &str, _limit: u64, _key: &Key) -> std::result::Result<Reply, Trouble> {
        Err(Trouble::Other("there is no way to ask with a key".into()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reply {
    Body(Vec<u8>),
    Missing,
}

/// Why a site gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trouble {
    /// The key is wrong or no longer valid.
    Refused,
    Busy,
    Other(String),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Refused => f.write_str("the key was not accepted"),
            Self::Busy => f.write_str("the site is busy, so try again later"),
            Self::Other(why) => f.write_str(why),
        }
    }
}

impl From<Trouble> for Error {
    fn from(trouble: Trouble) -> Self {
        Self::new(trouble.to_string())
    }
}

/// Whether pictures may be looked for online. All copies are the same switch, and it works at once.
#[derive(Debug, Clone)]
pub struct Lookups(Arc<AtomicBool>);

impl Lookups {
    pub fn new(on: bool) -> Self {
        Self(Arc::new(AtomicBool::new(on)))
    }

    pub fn are_on(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    pub fn turn(&self, on: bool) {
        self.0.store(on, Ordering::Relaxed);
    }
}

/// Enough for the largest download on a slow line.
const WHOLE: Duration = Duration::from_secs(600);

/// Tries again when a weak connection drops.
pub struct Web {
    tries: u32,
    connect: Duration,
    /// For one try, with everything.
    whole: Duration,
    off: bool,
    /// The user's switch, for pictures.
    lookups: Option<Lookups>,
    /// What an address may start with, up to the slash after the site's name. `None` allows every address, and
    /// lets a site pass the question on to another one.
    only: Option<Vec<String>>,
    /// A pretend internet on this computer, for trying the window out.
    stand_in: Option<String>,
}

impl Web {
    /// For something the user is waiting for and wants to succeed.
    pub fn patient() -> Self {
        Self {
            tries: 4,
            connect: Duration::from_secs(20),
            whole: WHOLE,
            off: false,
            lookups: None,
            only: None,
            stand_in: None,
        }
    }

    /// For pictures, which can be fetched another time, or never while the user has turned that off or
    /// `MACHINECOVE_OFFLINE` is set.
    pub fn brief(lookups: &Lookups) -> Self {
        Self { lookups: Some(lookups.clone()), ..Self::only(&PICTURES) }
    }

    /// For addresses that start with one of these, each up to the slash after the site's name. Never while
    /// `MACHINECOVE_OFFLINE` is set.
    pub fn only(places: &[&str]) -> Self {
        let stand_in = std::env::var("MACHINECOVE_PRETEND_WEB").ok().filter(|p| p.parse::<u16>().is_ok());
        Self {
            tries: 2,
            connect: Duration::from_secs(8),
            whole: WHOLE,
            off: std::env::var_os("MACHINECOVE_OFFLINE").is_some(),
            lookups: None,
            only: Some(places.iter().map(|p| (*p).to_string()).collect()),
            stand_in: stand_in.map(|port| format!("http://127.0.0.1:{port}/")),
        }
    }

    pub fn within(self, whole: Duration) -> Self {
        Self { whole, ..self }
    }

    fn fetch(&self, url: &str, limit: u64, key: Option<&Key>) -> std::result::Result<Reply, Trouble> {
        if self.off {
            return Err(Trouble::Other("MACHINECOVE_OFFLINE is set".into()));
        }
        let is_allowed = || self.lookups.as_ref().is_none_or(Lookups::are_on);
        let turned_off = || Trouble::Other("looking for pictures online is turned off".into());
        if !is_allowed() {
            return Err(turned_off());
        }
        if self.only.as_ref().is_some_and(|only| !only.iter().any(|place| url.starts_with(place))) {
            return Err(Trouble::Other("the address is not one of the known ones".into()));
        }
        let other =
            self.stand_in.as_ref().zip(url.strip_prefix("https://")).map(|(here, rest)| format!("{here}{rest}"));
        let url = other.as_deref().unwrap_or(url);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(url.starts_with("https:"))
            .max_redirects(if self.only.is_some() { 0 } else { 10 })
            .timeout_connect(Some(self.connect))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(self.whole))
            .user_agent("machinecove")
            .build()
            .into();
        let fetch = || {
            let mut question = agent.get(url);
            if let Some(key) = key {
                question = question.header("Authorization", format!("Bearer {}", key.secret()));
            }
            let mut answer = question.call()?;
            // Without redirects, one arrives here as an ordinary answer.
            if !answer.status().is_success() {
                return Err(ureq::Error::StatusCode(answer.status().as_u16()));
            }
            answer.body_mut().with_config().limit(limit.saturating_add(1)).read_to_vec()
        };
        let mut tries = 1;
        loop {
            match fetch() {
                Ok(bytes) => return Ok(Reply::Body(bytes)),
                Err(ureq::Error::StatusCode(404)) => return Ok(Reply::Missing),
                Err(ureq::Error::StatusCode(401 | 403)) if key.is_some() => return Err(Trouble::Refused),
                Err(ureq::Error::StatusCode(429)) => return Err(Trouble::Busy),
                Err(ureq::Error::StatusCode(code)) if code < 500 => {
                    return Err(Trouble::Other(format!("the download failed: the site answered {code}")));
                }
                Err(_) if tries < self.tries => {
                    std::thread::sleep(Duration::from_secs(tries.into()));
                    tries += 1;
                    if !is_allowed() {
                        return Err(turned_off());
                    }
                }
                Err(e) => return Err(Trouble::Other(format!("the download failed: {e}"))),
            }
        }
    }
}

impl Download for Web {
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        Ok(match self.fetch(url, limit, None)? {
            Reply::Body(bytes) => Some(bytes),
            Reply::Missing => None,
        })
    }

    fn ask(&self, url: &str, limit: u64, key: &Key) -> std::result::Result<Reply, Trouble> {
        self.fetch(url, limit, Some(key))
    }
}
