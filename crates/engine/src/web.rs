//! Downloads from the internet.

use crate::key::Key;
use crate::{Error, Result};
use std::fmt;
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

/// Tries again when a weak connection drops.
pub struct Web {
    tries: u32,
    connect: Duration,
    off: bool,
    /// What an address may start with, up to the slash after the site's name. `None` allows every address, and
    /// lets a site pass the question on to another one.
    only: Option<Vec<String>>,
    /// A pretend internet on this computer, for trying the window out.
    stand_in: Option<String>,
}

impl Web {
    /// For something the user is waiting for and wants to succeed.
    pub fn patient() -> Self {
        Self { tries: 4, connect: Duration::from_secs(20), off: false, only: None, stand_in: None }
    }

    /// For pictures, which can be fetched another time, or never if `MACHINECOVE_OFFLINE` is set.
    pub fn brief() -> Self {
        let off = std::env::var_os("MACHINECOVE_OFFLINE").is_some();
        let stand_in = std::env::var("MACHINECOVE_PRETEND_WEB").ok().filter(|p| p.parse::<u16>().is_ok());
        Self { off, stand_in: stand_in.map(|port| format!("http://127.0.0.1:{port}/")), ..Self::only(&PICTURES) }
    }

    /// For addresses that start with one of these, each up to the slash after the site's name.
    pub fn only(places: &[&str]) -> Self {
        let only = Some(places.iter().map(|p| (*p).to_string()).collect());
        Self { tries: 2, connect: Duration::from_secs(8), off: false, only, stand_in: None }
    }

    fn fetch(&self, url: &str, limit: u64, key: Option<&Key>) -> std::result::Result<Reply, Trouble> {
        if self.off {
            return Err(Trouble::Other("MACHINECOVE_OFFLINE is set".into()));
        }
        if self.only.as_ref().is_some_and(|only| !only.iter().any(|place| url.starts_with(place))) {
            return Err(Trouble::Other("the address is not one that pictures come from".into()));
        }
        let other =
            self.stand_in.as_ref().zip(url.strip_prefix("https://")).map(|(here, rest)| format!("{here}{rest}"));
        let url = other.as_deref().unwrap_or(url);
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(url.starts_with("https:"))
            .max_redirects(if self.only.is_some() { 0 } else { 10 })
            .timeout_connect(Some(self.connect))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(600)))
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
