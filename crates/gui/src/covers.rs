//! Loads pictures off the main thread, and only for those on or near the screen.

use image::imageops::FilterType;
use machinecove_engine::album::Album;
use machinecove_engine::art::{Look, picked};
use machinecove_engine::web::{Download, Lookups, Web};
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

pub type Picture = SharedPixelBuffer<Rgba8Pixel>;

/// How many downloaded bytes are held on to, so that scrolling back needs no internet.
const HELD: usize = 48 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    /// One that Steam uses, and when it was written: a new picture often has the old one's name.
    File(PathBuf, Option<SystemTime>),
    /// Any file the user might pick.
    Local(PathBuf),
    /// What this game will get.
    Game {
        title: String,
        look: Look,
    },
    Web(String),
    /// Only a painted cover.
    None,
}

/// Where a loaded picture goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Game(String),
    /// On a picture page with this ticket.
    Item(u64, usize),
    Large(u64, usize),
}

pub struct Request {
    pub target: Target,
    pub source: Source,
    pub size: (u32, u32),
    /// Turned off when nobody waits for it any more.
    pub wanted: Arc<AtomicBool>,
}

pub struct Loader {
    send: std::sync::mpsc::Sender<Request>,
}

impl Loader {
    pub fn start(
        album: Album,
        lookups: &Lookups,
        done: impl Fn(Request, Option<Picture>) + Send + Sync + 'static,
    ) -> Self {
        let (send, receive) = channel();
        let receive: Arc<Mutex<Receiver<Request>>> = Arc::new(Mutex::new(receive));
        let (done, held) = (Arc::new(done), Arc::new(Mutex::new(HashMap::new())));
        for _ in 0..4 {
            let (receive, done, album, held) = (receive.clone(), done.clone(), album.clone(), held.clone());
            let lookups = lookups.clone();
            std::thread::spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|r| r.recv().ok());
                    let Some(request) = next else { return };
                    if !request.wanted.load(Ordering::Relaxed) {
                        continue;
                    }
                    let picture = bytes(&request.source, &album, &Web::brief(&lookups), &held)
                        .and_then(|b| decode(&b, request.size));
                    done(request, picture);
                }
            });
        }
        Self { send }
    }

    pub fn ask(&self, request: Request) {
        let _ = self.send.send(request);
    }
}

type Held = Mutex<HashMap<String, Arc<Vec<u8>>>>;

fn bytes(source: &Source, album: &Album, web: &Web, held: &Held) -> Option<Arc<Vec<u8>>> {
    Some(Arc::new(match source {
        Source::None => return None,
        Source::File(path, _) => fs::read(path).ok()?,
        Source::Local(path) => picked::from_file(path).ok()?,
        Source::Game { title, look } => album.cover(title, look, web)?,
        Source::Web(url) => {
            if let Some(bytes) = held.lock().ok().and_then(|h| h.get(url).cloned()) {
                return Some(bytes);
            }
            let bytes = Arc::new(web.get(url, picked::LARGEST).ok()??);
            if let Ok(mut held) = held.lock() {
                if held.values().map(|b| b.len()).sum::<usize>() + bytes.len() > HELD {
                    held.clear();
                }
                held.insert(url.clone(), bytes.clone());
            }
            return Some(bytes);
        }
    }))
}

fn decode(bytes: &[u8], (width, height): (u32, u32)) -> Option<Picture> {
    let picture = picked::decode(bytes).ok()?;
    // Never larger than it is shown, so that hundreds of covers fit in memory.
    let picture = if picture.width() > width || picture.height() > height {
        picture.resize_to_fill(width.max(1), height.max(1), FilterType::Triangle)
    } else {
        picture
    };
    let rgba = picture.into_rgba8();
    Some(Picture::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}
