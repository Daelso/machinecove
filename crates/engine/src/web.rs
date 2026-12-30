//! Downloads from the internet.

use crate::{Error, Result};
use std::time::Duration;

pub trait Download {
    /// The complete contents of `url`, which may be no longer than `limit`. `None` if there is no such file.
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>>;
}

/// Tries again when a weak connection drops.
pub struct Web {
    tries: u32,
    connect: Duration,
}

impl Web {
    /// For something the user is waiting for and wants to succeed.
    pub fn patient() -> Self {
        Self { tries: 4, connect: Duration::from_secs(20) }
    }

    /// For pictures, which can be fetched another time.
    pub fn brief() -> Self {
        Self { tries: 2, connect: Duration::from_secs(8) }
    }
}

impl Download for Web {
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(url.starts_with("https:"))
            .timeout_connect(Some(self.connect))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(600)))
            .user_agent("machinecove")
            .build()
            .into();
        let fetch = || agent.get(url).call()?.body_mut().with_config().limit(limit.saturating_add(1)).read_to_vec();
        let mut tries = 1;
        loop {
            match fetch() {
                Ok(bytes) => return Ok(Some(bytes)),
                Err(ureq::Error::StatusCode(404)) => return Ok(None),
                Err(_) if tries < self.tries => {
                    std::thread::sleep(Duration::from_secs(tries.into()));
                    tries += 1;
                }
                Err(e) => return Err(Error::new(format!("the download failed: {e}"))),
            }
        }
    }
}
