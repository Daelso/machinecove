//! Loads pictures off the main thread, and only for covers on or near the screen.

use image::imageops::FilterType;
use machinecove_engine::art;
use machinecove_engine::update::Web;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

pub type Picture = SharedPixelBuffer<Rgba8Pixel>;

#[derive(Debug, Clone)]
pub enum Source {
    File(PathBuf),
    /// Look the title up in Steam's store, and keep the answer in this folder.
    Store {
        title: String,
        cache: PathBuf,
    },
}

pub struct Request {
    pub game: usize,
    pub source: Source,
    pub size: (u32, u32),
}

pub struct Loader {
    send: std::sync::mpsc::Sender<Request>,
}

impl Loader {
    pub fn start(done: impl Fn(usize, Option<Picture>) + Send + Sync + 'static) -> Self {
        let (send, receive) = channel();
        let receive: Arc<Mutex<Receiver<Request>>> = Arc::new(Mutex::new(receive));
        let done = Arc::new(done);
        for _ in 0..4 {
            let (receive, done) = (receive.clone(), done.clone());
            std::thread::spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|r| r.recv().ok());
                    let Some(request) = next else { return };
                    let picture = bytes(&request.source).and_then(|b| decode(&b, request.size));
                    done(request.game, picture);
                }
            });
        }
        Self { send }
    }

    pub fn ask(&self, request: Request) {
        let _ = self.send.send(request);
    }
}

fn bytes(source: &Source) -> Option<Vec<u8>> {
    match source {
        Source::File(path) => fs::read(path).ok(),
        Source::Store { title, cache } => {
            let kept = cache.join(name_for(title));
            if let Ok(bytes) = fs::read(&kept) {
                return Some(bytes);
            }
            let found = art::cover(title, &Web).ok()??;
            let _ = fs::create_dir_all(cache).and_then(|()| fs::write(&kept, &found));
            Some(found)
        }
    }
}

fn name_for(title: &str) -> String {
    title.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(80).collect()
}

fn decode(bytes: &[u8], (width, height): (u32, u32)) -> Option<Picture> {
    let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(8192);
    limits.max_image_height = Some(8192);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader.decode().ok()?;
    // Never larger than it is shown, so that hundreds of covers fit in memory.
    let picture = if picture.width() > width || picture.height() > height {
        picture.resize_to_fill(width.max(1), height.max(1), FilterType::Triangle)
    } else {
        picture
    };
    let rgba = picture.into_rgba8();
    Some(Picture::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height()))
}

/// The upright cover Steam already shows for a shortcut.
pub fn in_steam(grid: &Path, app_id: u32) -> Option<PathBuf> {
    ["png", "jpg", "jpeg"].iter().map(|e| grid.join(format!("{app_id}p.{e}"))).find(|p| p.is_file())
}
