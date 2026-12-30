//! Loads pictures off the main thread, and only for covers on or near the screen.

use image::imageops::FilterType;
use machinecove_engine::art::{Gallery, Kind};
use machinecove_engine::web::Web;
use slint::{Rgba8Pixel, SharedPixelBuffer};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex};

pub type Picture = SharedPixelBuffer<Rgba8Pixel>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Source {
    File(PathBuf),
    /// Look this title up in Steam's store.
    Store(String),
    /// Only a painted cover.
    None,
}

pub struct Request {
    pub key: String,
    pub source: Source,
    pub size: (u32, u32),
}

pub struct Loader {
    send: std::sync::mpsc::Sender<Request>,
}

impl Loader {
    pub fn start(gallery: Gallery, done: impl Fn(Request, Option<Picture>) + Send + Sync + 'static) -> Self {
        let (send, receive) = channel();
        let receive: Arc<Mutex<Receiver<Request>>> = Arc::new(Mutex::new(receive));
        let done = Arc::new(done);
        for _ in 0..4 {
            let (receive, done, gallery) = (receive.clone(), done.clone(), gallery.clone());
            std::thread::spawn(move || {
                loop {
                    let next = receive.lock().ok().and_then(|r| r.recv().ok());
                    let Some(request) = next else { return };
                    let picture = bytes(&request.source, &gallery).and_then(|b| decode(&b, request.size));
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

fn bytes(source: &Source, gallery: &Gallery) -> Option<Vec<u8>> {
    match source {
        Source::None => None,
        Source::File(path) => fs::read(path).ok(),
        Source::Store(title) => {
            let found = gallery.from_store(title, &Web::brief()).ok()?;
            found.into_iter().find(|p| p.kind == Kind::Cover).map(|p| p.bytes)
        }
    }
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
