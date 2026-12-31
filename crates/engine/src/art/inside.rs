//! The icon that a game's own program carries.

use super::{Kind, picked};
use image::{DynamicImage, ImageFormat, ImageReader, Limits};
use machinecove_core::pe;
use std::fs::File;
use std::io::{BufReader, Cursor};
use std::path::Path;

/// Where the picture starts in an `.ico` file that holds just one.
const HEADER: usize = 22;
const PNG: &[u8] = b"\x89PNG";
const LONGEST_SIDE: u32 = 1024;

/// The program's icon as a PNG, or `None` if it has none that can be shown.
pub fn icon(exe: &Path) -> Option<Vec<u8>> {
    // Opening a pipe would wait for ever.
    if !exe.metadata().ok()?.is_file() {
        return None;
    }
    let icons = pe::icons(&mut BufReader::new(File::open(exe).ok()?)).ok()?;
    let picture = icons.iter().find_map(|i| decode(i).filter(is_visible))?;
    picked::shaped(&picture, Kind::Icon).ok()
}

fn decode(icon: &[u8]) -> Option<DynamicImage> {
    let inside = icon.get(HEADER..)?;
    // As an `.ico`, a PNG would have to be of one certain kind.
    let (bytes, format) = if inside.starts_with(PNG) { (inside, ImageFormat::Png) } else { (icon, ImageFormat::Ico) };
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(LONGEST_SIDE);
    limits.max_image_height = Some(LONGEST_SIDE);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().ok()
}

fn is_visible(picture: &DynamicImage) -> bool {
    picture.to_rgba8().pixels().any(|p| p.0.last().is_some_and(|a| *a > 0))
}
