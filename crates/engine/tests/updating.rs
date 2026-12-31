#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]
#![cfg(unix)]

use machinecove_engine::Result;
use machinecove_engine::update::{APPIMAGE_MANIFEST, MANIFEST, Updater, manifest_for};
use machinecove_engine::web::{Download, Web};
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

/// A pretend download site.
#[derive(Default)]
struct Site(RefCell<HashMap<String, Vec<u8>>>);

impl Download for Site {
    fn get(&self, url: &str, limit: u64) -> Result<Option<Vec<u8>>> {
        let body = self.0.borrow().get(url).cloned();
        assert!(body.iter().all(|b| b.len() as u64 <= limit));
        Ok(body)
    }
}

struct World {
    _dir: tempfile::TempDir,
    exe: PathBuf,
    site: Site,
    keys: minisign::KeyPair,
}

fn program(version: &str) -> Vec<u8> {
    format!("#!/bin/sh\necho machinecove {version}\n").into_bytes()
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("machinecove");
        fs::write(&exe, program("0.1.0")).unwrap();
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
        Self {
            exe,
            site: Site::default(),
            keys: minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap(),
            _dir: dir,
        }
    }

    fn publish(&self, version: &str, body: &[u8]) {
        let manifest = manifest_for(version, "machinecove-x86_64", body);
        let sig = minisign::sign(None, &self.keys.sk, Cursor::new(&manifest), None, None).unwrap().into_string();
        let mut site = self.site.0.borrow_mut();
        site.insert("https://x/latest.json".into(), manifest.into_bytes());
        site.insert("https://x/latest.json.minisig".into(), sig.into_bytes());
        site.insert("https://x/machinecove-x86_64".into(), body.to_vec());
    }

    fn updater<'a>(&'a self, key: &'a str) -> Updater<'a> {
        Updater { base: "https://x", key, current: "0.1.0", exe: &self.exe, manifest: MANIFEST, download: &self.site }
    }

    fn key(&self) -> String {
        self.keys.pk.to_base64()
    }

    #[track_caller]
    fn refused(&self) -> String {
        let key = self.key();
        let u = self.updater(&key);
        let e = u.check().and_then(|r| u.install(&r.expect("an update"))).unwrap_err();
        assert_eq!(fs::read(&self.exe).unwrap(), program("0.1.0"), "the program must be untouched");
        e.0
    }
}

#[test]
fn a_signed_newer_version_replaces_the_program_and_can_be_undone() {
    let w = World::new();
    w.publish("0.2.0", &program("0.2.0"));
    let key = w.key();
    let u = w.updater(&key);
    let release = u.check().unwrap().unwrap();
    assert_eq!(release.version, "0.2.0");
    u.install(&release).unwrap();
    assert_eq!(fs::read(&w.exe).unwrap(), program("0.2.0"));
    assert_eq!(fs::metadata(&w.exe).unwrap().permissions().mode() & 0o777, 0o755);
    u.go_back().unwrap();
    assert_eq!(fs::read(&w.exe).unwrap(), program("0.1.0"));
}

#[test]
fn the_same_or_an_older_version_is_not_an_update() {
    let w = World::new();
    let key = w.key();
    for v in ["0.1.0", "0.0.9"] {
        w.publish(v, &program(v));
        assert!(w.updater(&key).check().unwrap().is_none(), "{v}");
    }
    w.publish("0.10.0", &program("0.10.0"));
    assert!(w.updater(&key).check().unwrap().is_some());
}

#[test]
fn an_appimage_is_only_offered_an_appimage() {
    let w = World::new();
    w.publish("0.2.0", &program("0.2.0"));
    let key = w.key();
    let u = Updater { manifest: APPIMAGE_MANIFEST, ..w.updater(&key) };
    assert!(u.check().unwrap_err().0.contains("no published version"));
    let mut site = w.site.0.borrow_mut();
    for end in ["", ".minisig"] {
        let same = site[&format!("https://x/{MANIFEST}{end}")].clone();
        site.insert(format!("https://x/{APPIMAGE_MANIFEST}{end}"), same);
    }
    drop(site);
    assert_eq!(u.check().unwrap().unwrap().version, "0.2.0");
}

#[test]
fn someone_elses_signature_is_refused() {
    let mut w = World::new();
    w.publish("0.2.0", &program("0.2.0"));
    w.keys = minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap();
    let key = w.key();
    assert!(w.updater(&key).check().unwrap_err().0.contains("signature"));
}

#[test]
fn an_edited_manifest_or_program_is_refused() {
    let w = World::new();
    w.publish("0.2.0", &program("0.2.0"));
    w.site.0.borrow_mut().insert("https://x/machinecove-x86_64".into(), program("6.6.6"));
    assert!(w.refused().contains("does not match"));
    let manifest = manifest_for("0.3.0", "machinecove-x86_64", b"x");
    w.site.0.borrow_mut().insert("https://x/latest.json".into(), manifest.into_bytes());
    let key = w.key();
    assert!(w.updater(&key).check().unwrap_err().0.contains("signature"));
}

#[test]
fn a_program_that_does_not_start_here_is_not_installed() {
    let w = World::new();
    w.publish("0.2.0", b"#!/bin/sh\nexit 1\n");
    assert!(w.refused().contains("does not start"));
}

#[test]
fn a_file_name_that_points_elsewhere_is_refused() {
    let w = World::new();
    for file in ["../evil", "https://evil/x", ""] {
        let manifest = manifest_for("0.2.0", file, b"x");
        let sig = minisign::sign(None, &w.keys.sk, Cursor::new(&manifest), None, None).unwrap().into_string();
        w.site.0.borrow_mut().insert("https://x/latest.json".into(), manifest.into_bytes());
        w.site.0.borrow_mut().insert("https://x/latest.json.minisig".into(), sig.into_bytes());
        let key = w.key();
        assert!(w.updater(&key).check().is_err(), "{file}");
    }
}

#[test]
fn a_dropped_connection_is_tried_again_and_a_cut_off_file_is_never_accepted() {
    use std::io::{Read, Write};
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/file", server.local_addr().unwrap());
    let answers: [&[u8]; 3] = [
        b"",
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf",
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n0123456789",
    ];
    let thread = std::thread::spawn(move || {
        for answer in answers {
            let (mut c, _) = server.accept().unwrap();
            let _ = c.read(&mut [0; 2048]);
            c.write_all(answer).unwrap();
        }
    });
    assert_eq!(Web::patient().get(&url, 10).unwrap().unwrap(), b"0123456789");
    thread.join().unwrap();
}
