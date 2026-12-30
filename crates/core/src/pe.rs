//! Reads the few facts MachineCove needs from a Windows program.
//!
//! The file is untrusted. Every size and count is capped, only headers and the version resource are
//! read (never the whole file), and nothing is ever run.

use crate::{Error, Result};
use std::io::{Read, Seek, SeekFrom};

const RT_VERSION: u32 = 16;
const MAX_SECTIONS: u16 = 96;
const MAX_RESOURCES: usize = 512;
const MAX_VERSION_INFO: u32 = 64 * 1024;
const MAX_STRINGS: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Subsystem {
    Gui,
    Console,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeInfo {
    pub subsystem: Subsystem,
    pub is_dll: bool,
    /// Version details such as `ProductName`, in file order.
    pub strings: Vec<(String, String)>,
}

impl PeInfo {
    /// A version detail by name, ignoring case. Blank values count as missing.
    pub fn string(&self, key: &str) -> Option<&str> {
        self.strings.iter().find(|(k, v)| k.eq_ignore_ascii_case(key) && !v.trim().is_empty()).map(|(_, v)| v.as_str())
    }
}

pub fn read<R: Read + Seek>(r: &mut R) -> Result<PeInfo> {
    let not_windows = || Error::new("not a Windows program");
    let dos = bytes(r, 0, 64).map_err(|_| not_windows())?;
    if dos.get(..2) != Some(b"MZ") {
        return Err(not_windows());
    }
    let pe_at = u64::from(u32_at(&dos, 0x3c)?);
    let head = bytes(r, pe_at, 24).map_err(|_| Error::new("a DOS program, not a Windows one"))?;
    if head.get(..4) != Some(b"PE\0\0") {
        return Err(Error::new("a DOS or 16-bit Windows program"));
    }
    let sections = u16_at(&head, 6)?.min(MAX_SECTIONS);
    let optional_len = u16_at(&head, 20)?;
    let is_dll = u16_at(&head, 22)? & 0x2000 != 0;

    let optional = bytes(r, pe_at + 24, usize::from(optional_len))?;
    let directories = match u16_at(&optional, 0)? {
        0x10b => 96,
        0x20b => 112,
        _ => return Err(not_windows()),
    };
    let subsystem = match u16_at(&optional, 68)? {
        2 => Subsystem::Gui,
        3 => Subsystem::Console,
        _ => Subsystem::Other,
    };

    // Damaged or missing version info is common and harmless: the program still counts.
    let strings = u32_at(&optional, directories + 16)
        .ok()
        .filter(|rva| *rva != 0)
        .and_then(|rva| {
            let table = bytes(r, pe_at + 24 + u64::from(optional_len), usize::from(sections) * 40).ok()?;
            version_strings(r, &table, rva).ok()
        })
        .unwrap_or_default();
    Ok(PeInfo { subsystem, is_dll, strings })
}

fn version_strings<R: Read + Seek>(r: &mut R, sections: &[u8], rva: u32) -> Result<Vec<(String, String)>> {
    let root = file_offset(sections, rva).ok_or_else(|| Error::new("no resources"))?;
    let kind = directory_entry(r, root, 0, Some(RT_VERSION))?;
    let name = directory_entry(r, root, kind & 0x7fff_ffff, None)?;
    let data_at = directory_entry(r, root, name & 0x7fff_ffff, None)?;
    let data = bytes(r, root + u64::from(data_at & 0x7fff_ffff), 8)?;
    let (at, len) = (u32_at(&data, 0)?, u32_at(&data, 4)?);
    if len > MAX_VERSION_INFO {
        return Err(Error::new("version info too large"));
    }
    let offset = file_offset(sections, at).ok_or_else(|| Error::new("version info outside the file"))?;
    let blob = bytes(r, offset, len as usize)?;
    let mut out = Vec::new();
    collect_strings(&blob, 0, &mut out);
    Ok(out)
}

/// The target of the entry with this ID, or of the first entry.
fn directory_entry<R: Read + Seek>(r: &mut R, root: u64, at: u32, id: Option<u32>) -> Result<u32> {
    let head = bytes(r, root + u64::from(at), 16)?;
    let count = usize::from(u16_at(&head, 12)?) + usize::from(u16_at(&head, 14)?);
    let entries = bytes(r, root + u64::from(at) + 16, count.min(MAX_RESOURCES) * 8)?;
    entries
        .chunks_exact(8)
        .find(|e| id.is_none_or(|id| u32_at(e, 0) == Ok(id)))
        .ok_or_else(|| Error::new("no version info"))
        .and_then(|e| u32_at(e, 4))
}

fn file_offset(sections: &[u8], rva: u32) -> Option<u64> {
    sections.chunks_exact(40).find_map(|s| {
        let va = u32_at(s, 12).ok()?;
        let size = u32_at(s, 8).ok()?.max(u32_at(s, 16).ok()?);
        let inside = rva.checked_sub(va).filter(|d| *d < size)?;
        Some(u64::from(u32_at(s, 20).ok()?) + u64::from(inside))
    })
}

/// Walks the nested version blocks. Text values sit three levels down, below a language table.
fn collect_strings(block: &[u8], depth: usize, out: &mut Vec<(String, String)>) {
    let (Ok(value_words), Some(body)) = (u16_at(block, 2), block.get(6..)) else { return };
    let (key, key_len) = utf16_until_nul(body);
    let mut at = (6 + key_len).next_multiple_of(4);
    if depth == 3 {
        if value_words > 0 && out.len() < MAX_STRINGS {
            out.push((key, utf16_until_nul(block.get(at..).unwrap_or_default()).0));
        }
        return;
    }
    if depth == 1 && key != "StringFileInfo" {
        return;
    }
    if depth == 0 {
        at = (at + usize::from(value_words)).next_multiple_of(4);
    }
    while let Some(child) = block.get(at..) {
        let Ok(len) = u16_at(child, 0) else { return };
        let len = usize::from(len);
        if len < 6 {
            return;
        }
        collect_strings(child.get(..len).unwrap_or(child), depth + 1, out);
        at = (at + len).next_multiple_of(4);
    }
}

/// The text up to its end marker, and how many bytes it used.
fn utf16_until_nul(b: &[u8]) -> (String, usize) {
    let units: Vec<u16> =
        b.chunks_exact(2).filter_map(|c| c.try_into().ok().map(u16::from_le_bytes)).take_while(|u| *u != 0).collect();
    (String::from_utf16_lossy(&units), (units.len() + 1) * 2)
}

fn bytes<R: Read + Seek>(r: &mut R, at: u64, len: usize) -> Result<Vec<u8>> {
    r.seek(SeekFrom::Start(at))?;
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

fn u16_at(b: &[u8], at: usize) -> Result<u16> {
    b.get(at..at + 2)
        .and_then(|s| s.try_into().ok())
        .map(u16::from_le_bytes)
        .ok_or_else(|| Error::new("the header is cut short"))
}

fn u32_at(b: &[u8], at: usize) -> Result<u32> {
    b.get(at..at + 4)
        .and_then(|s| s.try_into().ok())
        .map(u32::from_le_bytes)
        .ok_or_else(|| Error::new("the header is cut short"))
}
