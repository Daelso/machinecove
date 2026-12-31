//! Pictures the user picked. They come from anywhere, so each one is checked and then saved anew: Steam only
//! ever gets files that MachineCove made itself.

use super::Kind;
use crate::{Error, Result, files};
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use sha2::{Digest, Sha256};
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

/// In bytes.
pub const LARGEST: u64 = 20 * 1024 * 1024;
/// Wide or high, in pixels.
const LONGEST_SIDE: u32 = 8192;

/// The contents of a picture file. Only ordinary files are read, and no more than allowed.
pub fn from_file(path: &Path) -> Result<Vec<u8>> {
    let what = path.metadata().map_err(|e| Error::at(path, e))?;
    if !what.is_file() {
        return Err(Error::at(path, "not a file"));
    }
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).map_err(|e| Error::at(path, e))?;
    file.take(LARGEST + 1).read_to_end(&mut bytes).map_err(|e| Error::at(path, e))?;
    if bytes.len() as u64 > LARGEST {
        return Err(too_large());
    }
    Ok(bytes)
}

fn too_large() -> Error {
    Error::new("The picture is too large. It may have up to 20 MB and 8192 pixels on each side.")
}

/// Whether this says it is a picture Steam can show, of a sensible size. Reads only the start of it.
pub(super) fn is_sensible(bytes: &[u8]) -> bool {
    let size = ImageReader::new(Cursor::new(bytes)).with_guessed_format().map(ImageReader::into_dimensions);
    super::extension(bytes).is_some() && matches!(size, Ok(Ok((w, h))) if w.max(h) <= LONGEST_SIDE)
}

/// Reads a PNG, JPEG or WebP picture, and turns it upright if the camera was not.
pub fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let format = image::guess_format(bytes).ok();
    if !matches!(format, Some(ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::WebP)) {
        return Err(Error::new("This is not a PNG, JPEG or WebP picture."));
    }
    let broken = |_| Error::new("The picture is damaged.");
    let mut reader =
        ImageReader::new(Cursor::new(bytes)).with_guessed_format().map_err(|e| Error::new(e.to_string()))?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(300 * 1024 * 1024);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| match e {
        image::ImageError::Limits(_) => too_large(),
        e => broken(e),
    })?;
    let (width, height) = decoder.dimensions();
    if width.max(height) > LONGEST_SIDE {
        return Err(too_large());
    }
    let turn = decoder.orientation().map_err(broken)?;
    let mut picture = DynamicImage::from_decoder(decoder).map_err(broken)?;
    picture.apply_orientation(turn);
    Ok(picture)
}

/// The picture in the shape that Steam shows this kind in, and no larger than Steam can use. Covers, wide
/// pictures and heroes keep the middle; logos and icons keep everything.
pub(super) fn shaped(picture: &DynamicImage, kind: Kind) -> Result<Vec<u8>> {
    let ((shape_w, shape_h), most, crop) = match kind {
        Kind::Cover => ((2, 3), (1200, 1800), true),
        Kind::Wide => ((92, 43), (920, 430), true),
        Kind::Hero => ((96, 31), (3840, 1240), true),
        Kind::Logo => ((16, 9), (1280, 720), false),
        Kind::Icon => ((1, 1), (256, 256), false),
    };
    let (w, h) = (picture.width(), picture.height());
    let mut out_of = if crop {
        let (width, height) = if w * shape_h > h * shape_w {
            ((h * shape_w / shape_h).max(1), h)
        } else {
            (w, (w * shape_h / shape_w).max(1))
        };
        picture.crop_imm((w - width) / 2, (h - height) / 2, width, height)
    } else {
        picture.clone()
    };
    if crop && out_of.width() > most.0 {
        out_of = out_of.resize_exact(most.0, most.1, FilterType::Lanczos3);
    } else if !crop && (w > most.0 || h > most.1) {
        out_of = out_of.resize(most.0, most.1, FilterType::Lanczos3);
    }
    let rgba = out_of.to_rgba8();
    let mut out = Cursor::new(Vec::new());
    // The shortcut names its icon's file, so that one is always a PNG.
    let written = if kind != Kind::Icon && rgba.pixels().all(|p| p.0.last() == Some(&255)) {
        let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92);
        out_of.to_rgb8().write_with_encoder(encoder)
    } else {
        rgba.write_to(&mut out, ImageFormat::Png)
    };
    written.map_err(|e| Error::new(format!("the picture could not be saved: {e}")))?;
    Ok(out.into_inner())
}

/// Where picked pictures are kept, so that they outlive an emptied cache or a removed SD card.
#[derive(Debug, Clone)]
pub struct Shelf {
    folder: PathBuf,
}

impl Shelf {
    pub fn new(folder: &Path) -> Self {
        Self { folder: folder.to_path_buf() }
    }

    /// Checks a picture, keeps it as a cover, and returns the name to ask for it with.
    pub fn keep(&self, bytes: &[u8]) -> Result<String> {
        if bytes.len() as u64 > LARGEST {
            return Err(too_large());
        }
        let cover = shaped(&decode(bytes)?, Kind::Cover)?;
        let extension = super::extension(&cover).unwrap_or("jpg");
        let sum: String = Sha256::digest(&cover).iter().take(16).map(|b| format!("{b:02x}")).collect();
        let name = format!("{sum}.{extension}");
        files::replace(&self.folder.join(&name), &cover)?;
        Ok(name)
    }

    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        is_name(name).then(|| from_file(&self.folder.join(name)).ok())?
    }

    /// Forgets the pictures that nothing uses any more.
    pub fn clear_except(&self, used: &[&str]) {
        for entry in std::fs::read_dir(&self.folder).into_iter().flatten().flatten() {
            if entry.file_name().to_str().is_some_and(|n| is_name(n) && !used.contains(&n)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }
}

/// Names come from the settings file, so only the kind that [`Shelf::keep`] gives out is good.
fn is_name(name: &str) -> bool {
    name.split_once('.').is_some_and(|(sum, extension)| {
        sum.len() == 32 && sum.bytes().all(|b| b.is_ascii_hexdigit()) && ["jpg", "png"].contains(&extension)
    })
}
