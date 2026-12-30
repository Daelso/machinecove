//! Updates MachineCove itself, so that a new version can be sent out without touching the computer.
//!
//! The download site is not trusted. The version, size and checksum of the program come from a small
//! file signed with the project's key, and only newer versions are accepted.

use crate::{Error, Result, files};
use minisign_verify::{PublicKey, Signature};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const MANIFEST: &str = "latest.json";
pub const SIGNATURE: &str = "latest.json.minisig";

const SMALL: u64 = 64 * 1024;
const LARGEST_PROGRAM: u64 = 512 * 1024 * 1024;
const TRIES: u32 = 4;

pub trait Download {
    /// The complete contents of `url`, which may be no longer than `limit`.
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>>;
}

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    version: String,
    file: String,
    size: u64,
    sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    file: String,
    size: u64,
    sha256: String,
}

pub struct Updater<'a> {
    pub base: &'a str,
    /// The public half of the project's signing key.
    pub key: &'a str,
    pub current: &'a str,
    pub exe: &'a Path,
    pub download: &'a dyn Download,
}

/// The file that describes a release, ready to be signed.
pub fn manifest_for(version: &str, file: &str, program: &[u8]) -> String {
    let manifest =
        Manifest { version: version.into(), file: file.into(), size: program.len() as u64, sha256: checksum(program) };
    serde_json::to_string_pretty(&manifest).unwrap_or_default()
}

impl Updater<'_> {
    /// The newest release, if it is newer than this one.
    pub fn check(&self) -> Result<Option<Release>> {
        let manifest = self.download.get(&format!("{}/{MANIFEST}", self.base), SMALL)?;
        let signature = self.download.get(&format!("{}/{SIGNATURE}", self.base), SMALL)?;
        verify(self.key, &manifest, &signature)?;
        let m: Manifest = serde_json::from_slice(&manifest)
            .map_err(|e| Error::new(format!("the update information is damaged: {e}")))?;
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if m.file.is_empty() || m.file.starts_with('.') || !m.file.chars().all(plain) {
            return Err(Error::new("the update information names an impossible file"));
        }
        let version = parse_version(&m.version)?;
        if version <= parse_version(self.current)? {
            return Ok(None);
        }
        let version = version.map(|n| n.to_string()).join(".");
        Ok(Some(Release { version, file: m.file, size: m.size, sha256: m.sha256 }))
    }

    /// Downloads a release, checks that it runs here, and puts it in place of this program.
    pub fn install(&self, release: &Release) -> Result<()> {
        if release.size > LARGEST_PROGRAM {
            return Err(Error::new("the update has an impossible size"));
        }
        let program = self.download.get(&format!("{}/{}", self.base, release.file), release.size)?;
        if program.len() as u64 != release.size || !checksum(&program).eq_ignore_ascii_case(&release.sha256) {
            return Err(Error::new("the downloaded program does not match its signed checksum, so it was not used"));
        }
        let mode = fs::metadata(self.exe).map_or(0o755, |m| m.permissions().mode() & 0o777);
        let new = files::temporary_for(self.exe)?;
        let old = self.previous();
        let result = files::create(&new, &program, mode).map_err(|e| Error::at(self.exe, e)).and_then(|()| {
            runs_as(&new, &release.version)?;
            let keep = || {
                match fs::remove_file(&old) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
                fs::hard_link(self.exe, &old).or_else(|_| fs::copy(self.exe, &old).map(drop))?;
                fs::rename(&new, self.exe)?;
                files::sync_folder(self.exe)
            };
            keep().map_err(|e| Error::at(self.exe, e))
        });
        if result.is_err() {
            let _ = fs::remove_file(&new);
        }
        result
    }

    /// Swaps back to the version from before the last update.
    pub fn go_back(&self) -> Result<()> {
        let old = self.previous();
        if !old.is_file() {
            return Err(Error::new("there is no earlier version to go back to"));
        }
        fs::rename(&old, self.exe).map_err(|e| Error::at(self.exe, e))
    }

    fn previous(&self) -> PathBuf {
        let mut name = self.exe.file_name().unwrap_or_default().to_os_string();
        name.push(".previous");
        self.exe.with_file_name(name)
    }
}

fn verify(key: &str, manifest: &[u8], signature: &[u8]) -> Result<()> {
    let refused = |_| Error::new("the update's signature is not from MachineCove, so it was not used");
    let key = PublicKey::from_base64(key).map_err(refused)?;
    let signature = Signature::decode(&String::from_utf8_lossy(signature)).map_err(refused)?;
    key.verify(manifest, &signature, false).map_err(refused)
}

fn checksum(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn parse_version(text: &str) -> Result<[u32; 3]> {
    let parts: Option<Vec<u32>> = text.split('.').map(|p| p.parse().ok()).collect();
    parts
        .and_then(|p| <[u32; 3]>::try_from(p).ok())
        .ok_or_else(|| Error::new("the update information has an impossible version"))
}

/// A program built for another system would leave no way back without help from outside.
fn runs_as(program: &Path, version: &str) -> Result<()> {
    let failed = |why: String| Error::new(format!("the new version does not start on this computer ({why})"));
    let mut tries = 0;
    let mut child = loop {
        match Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        {
            // Another thread starting a program can hold the new file open for a moment.
            Err(e) if e.kind() == io::ErrorKind::ExecutableFileBusy && tries < 50 => {
                tries += 1;
                std::thread::sleep(Duration::from_millis(20));
            }
            other => break other.map_err(|e| failed(e.to_string()))?,
        }
    };
    let started = Instant::now();
    while child.try_wait().map_err(|e| failed(e.to_string()))?.is_none() {
        if started.elapsed() > Duration::from_secs(20) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failed("no answer".into()));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().map_err(|e| failed(e.to_string()))?;
    let said = String::from_utf8_lossy(&out.stdout);
    if out.status.success() && said.split_whitespace().any(|w| w == version) {
        Ok(())
    } else {
        Err(failed("wrong answer".into()))
    }
}

/// Downloads over the internet, and tries again when a weak connection drops.
pub struct Web;

impl Download for Web {
    fn get(&self, url: &str, limit: u64) -> Result<Vec<u8>> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .https_only(url.starts_with("https:"))
            .timeout_connect(Some(Duration::from_secs(20)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(600)))
            .user_agent("machinecove")
            .build()
            .into();
        let fetch = || agent.get(url).call()?.body_mut().with_config().limit(limit.saturating_add(1)).read_to_vec();
        let mut tries = 1;
        loop {
            match fetch() {
                Ok(bytes) => return Ok(bytes),
                Err(ureq::Error::StatusCode(404)) => return Err(Error::new("no published version was found")),
                Err(_) if tries < TRIES => {
                    std::thread::sleep(Duration::from_secs(tries.into()));
                    tries += 1;
                }
                Err(e) => return Err(Error::new(format!("the update could not be downloaded: {e}"))),
            }
        }
    }
}
