//! Valve's list of Proton versions, from Steam's local app info cache.
//!
//! The cache covers every app Steam has seen and can be very large, so unrelated apps are skipped
//! over without being read.

use crate::bvdf::{self, Entry, Value};
use crate::{Error, Result};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};

/// The app that carries Valve's list of official compatibility tools.
const STEAM_PLAY_MANIFESTS: u32 = 891_390;
const MAX_ENTRY: u64 = 16 << 20;
const MAX_KEYS: u32 = 1 << 20;
/// Sizes in the split format.
const HEADER_LEN: u64 = 44;
const CHECKSUM_LEN: u32 = 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtonTool {
    /// The name `config.vdf` uses.
    pub name: String,
    pub display_name: String,
    pub app_id: Option<u32>,
    /// Other names for the same tool, such as `proton-stable`.
    pub aliases: Vec<String>,
}

/// The tools that run Windows programs on Linux, from one of Steam's app info files.
///
/// Since late 2026 Steam splits the list into the 256 files of `appcache/appinfo/`; read them all and
/// combine the results. Older versions keep one `appcache/appinfo.vdf`.
pub fn proton_tools<R: Read + Seek>(r: &mut BufReader<R>) -> Result<Vec<ProtonTool>> {
    let apps = match u32le(r)? {
        0x0756_442a => apps_mentioning(r, "compat_tools")?,
        // The header after "size": state, time, token, two checksums and a change number. The oldest
        // format lacks the second checksum.
        0x0756_4429 => single_app(r, true, 60)?,
        0x0756_4428 => single_app(r, false, 60)?,
        0x0756_4427 => single_app(r, false, 40)?,
        other => return Err(Error::new(format!("unknown app info format {other:#010x}"))),
    };
    let mut tools: Vec<ProtonTool> = Vec::new();
    for tool in apps.iter().flat_map(|app| tools_in(app)) {
        if !tools.iter().any(|t| t.name == tool.name) {
            tools.push(tool);
        }
    }
    Ok(tools)
}

/// Reads a split file (format v42), after its magic number: every app in it, or none if the file's
/// key table shows that no app uses `key`.
///
/// Layout: header, index of apps (ID, offset, size), key table, then the apps themselves.
fn apps_mentioning<R: Read + Seek>(r: &mut BufReader<R>, key: &str) -> Result<Vec<Vec<Entry>>> {
    let mut header = [0u32; 10];
    for field in &mut header {
        *field = u32le(r)?;
    }
    let [_, _, _, app_count, index_len, key_count, keys_len, data_len, _, _] = header;
    if u64::from(index_len) > MAX_ENTRY || u64::from(keys_len) > MAX_ENTRY || app_count > index_len / 16 {
        return Err(Error::new("the app index has an impossible size"));
    }
    let mut sizes = Vec::new();
    for _ in 0..app_count {
        let [_, offset, size, rest] = [u32le(r)?, u32le(r)?, u32le(r)?, u32le(r)?];
        r.seek_relative(rest.into())?;
        sizes.push((offset, size));
    }
    let keys = key_table(r, key_count)?;
    if !keys.iter().any(|k| k.eq_ignore_ascii_case(key.as_bytes())) {
        return Ok(Vec::new());
    }
    let start = HEADER_LEN + u64::from(index_len) + u64::from(keys_len);
    let mut apps = Vec::new();
    for (offset, size) in sizes {
        if size < CHECKSUM_LEN || size > data_len || u64::from(size) > MAX_ENTRY {
            return Err(Error::new("an app has an impossible size"));
        }
        r.seek(SeekFrom::Start(start + u64::from(offset) + u64::from(CHECKSUM_LEN)))?;
        let mut payload = Vec::new();
        r.by_ref().take(u64::from(size - CHECKSUM_LEN)).read_to_end(&mut payload)?;
        apps.push(bvdf::parse_with_key_table(&payload, Some(&keys))?);
    }
    Ok(apps)
}

/// Reads Valve's main Proton list out of a single-file `appinfo.vdf`, after its magic number.
fn single_app<R: Read + Seek>(r: &mut BufReader<R>, has_key_table: bool, header: u64) -> Result<Vec<Vec<Entry>>> {
    u32le(r)?;
    let table_at = if has_key_table { Some(u64::from(u32le(r)?) | (u64::from(u32le(r)?) << 32)) } else { None };
    let payload = loop {
        let app = u32le(r)?;
        if app == 0 {
            return Ok(Vec::new());
        }
        let size = u64::from(u32le(r)?);
        if app != STEAM_PLAY_MANIFESTS {
            r.seek_relative(size.cast_signed())?;
            continue;
        }
        if !(header..MAX_ENTRY).contains(&size) {
            return Err(Error::new("the Proton list has an impossible size"));
        }
        r.seek_relative(header.cast_signed())?;
        let mut payload = Vec::new();
        r.by_ref().take(size - header).read_to_end(&mut payload)?;
        break payload;
    };
    let keys = match table_at {
        Some(at) => {
            r.seek(SeekFrom::Start(at))?;
            let count = u32le(r)?;
            Some(key_table(r, count)?)
        }
        None => None,
    };
    Ok(vec![bvdf::parse_with_key_table(&payload, keys.as_deref())?])
}

fn tools_in(app: &[Entry]) -> Vec<ProtonTool> {
    let tools = bvdf::map(app, "appinfo")
        .and_then(|a| bvdf::map(a, "extended"))
        .and_then(|e| bvdf::map(e, "compat_tools"))
        .unwrap_or_default();
    tools
        .iter()
        .filter_map(|e| {
            let Value::Map(t) = &e.value else { return None };
            let lists = |key, os: &str| bvdf::text(t, key).is_none_or(|v| v.split(',').any(|o| o.trim() == os));
            if !lists("from_oslist", "windows") || !lists("to_oslist", "linux") {
                return None;
            }
            let name = String::from_utf8_lossy(&e.key).into_owned();
            Some(ProtonTool {
                display_name: bvdf::text(t, "display_name").unwrap_or_else(|| name.clone()),
                app_id: bvdf::int(t, "appid").map(i32::cast_unsigned),
                aliases: bvdf::text(t, "aliases")
                    .unwrap_or_default()
                    .split(',')
                    .map(|a| a.trim().to_string())
                    .filter(|a| !a.is_empty())
                    .collect(),
                name,
            })
        })
        .collect()
}

fn key_table<R: Read>(r: &mut BufReader<R>, count: u32) -> Result<Vec<Vec<u8>>> {
    if count > MAX_KEYS {
        return Err(Error::new("the key table has an impossible size"));
    }
    let mut keys = Vec::new();
    for _ in 0..count {
        let mut key = Vec::new();
        r.by_ref().take(4096).read_until(0, &mut key)?;
        if key.pop() != Some(0) {
            return Err(Error::new("the key table is damaged"));
        }
        keys.push(key);
    }
    Ok(keys)
}

fn u32le<R: Read>(r: &mut R) -> Result<u32> {
    let mut b = [0u8; 4];
    r.read_exact(&mut b)?;
    Ok(u32::from_le_bytes(b))
}
