//! A cover for games without a picture: a painted boat hull, with the title where a boat carries its name.

use super::Kind;
use crate::{Error, Result};
use ab_glyph::{Font, FontRef, PxScale, ScaleFont, point};
use image::{ImageFormat, Rgb, RgbImage};
use std::io::Cursor;

static LETTERS: &[u8] = include_bytes!("../../fonts/BarlowCondensed-Bold.ttf");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hull {
    pub paint: u32,
    /// Below the painted waterline.
    pub band: u32,
    /// Lettering that stands out on the paint.
    pub ink: u32,
}

const HULLS: [Hull; 8] = [
    Hull { paint: 0x8a3027, band: 0x1f2f36, ink: 0xfff1dc },
    Hull { paint: 0x1f6650, band: 0xb5382a, ink: 0xf1f8ee },
    Hull { paint: 0xdba526, band: 0x26363d, ink: 0x1b2226 },
    Hull { paint: 0x24468a, band: 0xc9472b, ink: 0xeef3ff },
    Hull { paint: 0xd5dcd8, band: 0x8a3027, ink: 0x1c2a2f },
    Hull { paint: 0xb8481a, band: 0x20343c, ink: 0xfff6ea },
    Hull { paint: 0x4d4379, band: 0xdba526, ink: 0xf4f0ff },
    Hull { paint: 0x4c6872, band: 0x8a3027, ink: 0xf4fafa },
];

/// The same title always gets the same colours.
pub fn hull(title: &str) -> Hull {
    let sum = title.bytes().fold(7u32, |sum, b| sum.wrapping_mul(31).wrapping_add(b.into()));
    let [first, ..] = HULLS;
    HULLS.get(sum as usize % HULLS.len()).copied().unwrap_or(first)
}

pub fn picture(title: &str, kind: Kind) -> Result<Vec<u8>> {
    let (width, height) = if kind == Kind::Cover { (600u32, 900u32) } else { (920, 430) };
    let hull = hull(title);
    let line = height * 80 / 100;
    let mut image = RgbImage::from_fn(width, height, |_, y| {
        colour(if y < line {
            hull.paint
        } else if y < line + height / 40 {
            hull.ink
        } else {
            hull.band
        })
    });
    let margin = 46.0;
    letter(&mut image, title, hull.ink, margin, (width as f32 - 2.0 * margin, line as f32 - 1.6 * margin))?;
    let mut out = Cursor::new(Vec::new());
    image.write_to(&mut out, ImageFormat::Png).map_err(|e| Error::new(format!("a cover could not be painted: {e}")))?;
    Ok(out.into_inner())
}

/// Writes the title as large as fits. A title in letters the font lacks is left to Steam's own label.
fn letter(image: &mut RgbImage, title: &str, ink: u32, margin: f32, room: (f32, f32)) -> Result<()> {
    let font = FontRef::try_from_slice(LETTERS).map_err(|e| Error::new(e.to_string()))?;
    if title.chars().any(|c| !c.is_whitespace() && font.glyph_id(c).0 == 0) {
        return Ok(());
    }
    let mut size = 150.0;
    let lines = loop {
        let lines = wrap(&font, title, size, room.0);
        let fits = lines.len() as f32 * size * 0.95 <= room.1 && lines.iter().all(|l| width(&font, l, size) <= room.0);
        if fits {
            break lines;
        }
        size -= 6.0;
        if size < 40.0 {
            let most = (room.1 / (size * 0.95)) as usize;
            break lines.into_iter().take(most).collect();
        }
    };
    let ink = colour(ink);
    let scaled = font.as_scaled(PxScale::from(size));
    for (row, line) in lines.iter().enumerate() {
        let baseline = margin * 0.7 + scaled.ascent() * 0.92 + row as f32 * size * 0.95;
        let mut x = margin;
        for c in line.chars() {
            let id = font.glyph_id(c);
            if let Some(shape) = font.outline_glyph(id.with_scale_and_position(size, point(x, baseline))) {
                let corner = shape.px_bounds().min;
                shape.draw(|dx, dy, cover| {
                    let (px, py) = (corner.x + dx as f32, corner.y + dy as f32);
                    if px >= 0.0
                        && py >= 0.0
                        && let Some(pixel) = image.get_pixel_mut_checked(px as u32, py as u32)
                    {
                        for (now, want) in pixel.0.iter_mut().zip(ink.0) {
                            *now = (f32::from(*now) + (f32::from(want) - f32::from(*now)) * cover.min(1.0)) as u8;
                        }
                    }
                });
            }
            x += scaled.h_advance(id);
        }
    }
    Ok(())
}

fn wrap(font: &FontRef, title: &str, size: f32, room: f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for word in title.split_whitespace() {
        match lines.last_mut() {
            Some(line) if width(font, &format!("{line} {word}"), size) <= room => {
                line.push(' ');
                line.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    lines
}

fn width(font: &FontRef, text: &str, size: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(size));
    text.chars().map(|c| scaled.h_advance(font.glyph_id(c))).sum()
}

fn colour(c: u32) -> Rgb<u8> {
    let [_, r, g, b] = c.to_be_bytes();
    Rgb([r, g, b])
}
