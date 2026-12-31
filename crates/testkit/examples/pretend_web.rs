//! A pretend Steam store and SteamGridDB on this computer, to try the window's picture pages on.
//!
//! cargo run -p machinecove-testkit --example pretend_web -- <port>
//! then start the window with MACHINECOVE_PRETEND_WEB=<port>. The key is 32 times the letter d.

use image::{ImageFormat, Rgb, RgbImage};
use serde_json::json;
use std::io::{BufRead, BufReader, Cursor, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::time::Duration;

const KEY: &str = "dddddddddddddddddddddddddddddddd";
const COVERS: usize = 120;

fn main() -> std::io::Result<()> {
    let port = std::env::args().nth(1).and_then(|p| p.parse().ok()).unwrap_or(8099);
    let server = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
    for stream in server.incoming().flatten() {
        std::thread::spawn(move || answer(stream));
    }
    Ok(())
}

fn answer(mut stream: TcpStream) {
    let mut lines = BufReader::new(&stream).lines().map_while(Result::ok);
    let first = lines.next().unwrap_or_default();
    let address = first.split(' ').nth(1).unwrap_or_default().trim_start_matches('/').to_string();
    let known = lines.take_while(|l| !l.is_empty()).any(|l| l.to_lowercase().contains(&format!("bearer {KEY}")));
    // About as slow as a weak Wi-Fi.
    std::thread::sleep(Duration::from_millis(60 + number(&address) as u64 % 240));
    let (site, path) = address.split_once('/').unwrap_or_default();
    let (status, body) = match site {
        "api.steampowered.com" => ("200 OK", store(&unescape(path)).into_bytes()),
        "www.steamgriddb.com" if !known => ("401 Unauthorized", br#"{"success":false}"#.to_vec()),
        "www.steamgriddb.com" => ("200 OK", grids(&unescape(path)).into_bytes()),
        _ => ("200 OK", scene(path)),
    };
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = stream.write_all(&body);
}

fn store(path: &str) -> String {
    let item = |id: u32, name: &str| {
        json!({"type": 0, "appid": id, "name": name, "assets": {
            "asset_url_format": format!("steam/apps/{id}/${{FILENAME}}"),
            "library_capsule": "small.jpg", "library_capsule_2x": "small.jpg",
            "header": "header.jpg", "library_hero": "hero.jpg"}})
    };
    let items = match path.split("\"search_term\":\"").nth(1).and_then(|t| t.split('"').next()) {
        Some(term) => {
            let id = number(term);
            let more = ["II", "Remastered", "Tactics", "Origins", "Online", "Zero"].iter().zip(1..);
            let mut all = vec![item(id, term)];
            all.extend(more.map(|(end, i)| item(id + i, &format!("{term} {end}"))));
            all
        }
        None => {
            let id = path.split("\"appid\":").nth(1).and_then(|t| t.split('}').next()).and_then(|t| t.parse().ok());
            vec![item(id.unwrap_or(1), "Some Game")]
        }
    };
    json!({"response": {"store_items": items}}).to_string()
}

fn grids(path: &str) -> String {
    if let Some(term) = path.strip_prefix("api/v2/search/autocomplete/") {
        let game = |id: u32, name: String| json!({"id": id, "name": name, "types": [], "verified": true});
        return json!({"success": true, "data": [game(1, term.into()), game(2, format!("{term} 2"))]}).to_string();
    }
    let page: usize = path.split("page=").nth(1).and_then(|p| p.parse().ok()).unwrap_or(0);
    let seed = number(path.split('?').next().unwrap_or_default());
    let list = match path.split('/').nth(2).unwrap_or_default() {
        "heroes" => "hero",
        "logos" => "logo",
        "icons" => "icon",
        _ if path.contains("920x430") => "header",
        _ => "grid",
    };
    let cover = |i: usize| {
        let by = ["Ann", "Tide", "Old Salt", "Marlow"][i % 4];
        json!({"id": i, "url": format!("https://cdn2.steamgriddb.com/{list}/{seed}-{i}.png"),
            "thumb": format!("https://cdn2.steamgriddb.com/thumb/{seed}-{i}.jpg"), "author": {"name": by}})
    };
    let covers: Vec<_> = (page * 50..COVERS.min((page + 1) * 50)).map(cover).collect();
    json!({"success": true, "page": page, "total": COVERS, "limit": 50, "data": covers}).to_string()
}

/// Hills under a sky, with colours that depend on the name.
fn scene(path: &str) -> Vec<u8> {
    let name = path.trim_end_matches(|c: char| c.is_ascii_alphabetic()).replace("thumb", "grid");
    let seed = number(&name);
    let (w, h) = if path.contains("header") {
        (460, 215)
    } else if path.contains("hero") {
        (960, 310)
    } else if path.contains("logo") {
        (400, 160)
    } else if path.contains("icon") {
        (128, 128)
    } else {
        (400, 600)
    };
    let pick = |n: u32| (seed.rotate_left(n * 5) % 1000) as f32 / 1000.0;
    let sky = |t: f32| [40.0 + 190.0 * pick(1) * t, 50.0 + 130.0 * pick(2) * t, 90.0 + 130.0 * pick(3) * (1.0 - t)];
    let (sun_x, sun_y, sun_r) =
        (w as f32 * pick(4), h as f32 * (0.15 + 0.35 * pick(5)), w as f32 * (0.08 + 0.1 * pick(6)));
    let picture = RgbImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let mut c = sky(fy / h as f32);
        if (fx - sun_x).hypot(fy - sun_y) < sun_r {
            c = [250.0, 225.0, 170.0];
        }
        for layer in 0..4 {
            let l = layer as f32;
            let wave = (fx / w as f32 * (3.0 + 4.0 * pick(7 + layer)) + 6.0 * pick(11 + layer)).sin();
            if fy > h as f32 * (0.5 + 0.12 * l + 0.05 * wave) {
                c = sky(1.0 - l * 0.2).map(|v| v * (0.62 - 0.13 * l));
            }
        }
        Rgb(c.map(|v| v as u8))
    });
    let mut out = Cursor::new(Vec::new());
    let format = if path.ends_with("png") { ImageFormat::Png } else { ImageFormat::Jpeg };
    let _ = picture.write_to(&mut out, format);
    out.into_inner()
}

fn number(text: &str) -> u32 {
    text.bytes().fold(2_166_136_261, |n: u32, b| (n ^ u32::from(b)).wrapping_mul(16_777_619)) % 900_000_000
}

fn unescape(text: &str) -> String {
    let bytes = text.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while let Some(b) = bytes.get(i) {
        let code = text.get(i + 1..i + 3).filter(|_| *b == b'%').and_then(|h| u8::from_str_radix(h, 16).ok());
        out.push(code.unwrap_or(*b));
        i += if code.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}
