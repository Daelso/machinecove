//! Showing new pictures in a Steam that is already running.
//!
//! Steam's own window is a web page. If the user has opened its control port, as Decky Loader does, that page can
//! be asked to use a picture at once. MachineCove never opens the port itself: any program could then use it.

use crate::art::{self, Kind};
use crate::{Error, Result, files};
use base64::Engine as _;
use base64::prelude::BASE64_STANDARD;
use serde::Deserialize;
use serde_json::{Value, json};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::PathBuf;
use std::time::Duration;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

/// Where Steam listens, on this computer only.
pub const PORT: u16 = 8080;
const LONGEST_ANSWER: usize = 1 << 20;
const PATIENCE: Duration = Duration::from_secs(5);

/// A picture that is already in place, for the Steam that has not noticed it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub app_id: u32,
    pub title: String,
    pub kind: Kind,
    pub file: PathBuf,
}

#[derive(Deserialize)]
struct Page {
    #[serde(default)]
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default, rename = "webSocketDebuggerUrl")]
    socket: String,
}

/// Fails if Steam does not listen or refuses a picture. Nothing is lost then: it finds the files when it next starts.
pub fn show(port: u16, pictures: &[Shown]) -> Result<()> {
    let mut steam = connect(port)?;
    for (number, picture) in (1_u32..).zip(pictures) {
        let question = json!({
            "id": number,
            "method": "Runtime.evaluate",
            "params": { "expression": script(picture)?, "awaitPromise": true, "returnByValue": true },
        });
        steam.send(Message::text(question.to_string())).map_err(failed)?;
        if answer(&mut steam, number)?.pointer("/result/result/value") != Some(&Value::Bool(true)) {
            return Err(Error::new(format!("Steam did not take the picture for {}", picture.title)));
        }
    }
    Ok(())
}

fn connect(port: u16) -> Result<WebSocket<TcpStream>> {
    let agent: ureq::Agent =
        ureq::Agent::config_builder().proxy(None).max_redirects(0).timeout_global(Some(PATIENCE)).build().into();
    let list = agent
        .get(format!("http://127.0.0.1:{port}/json"))
        .call()
        .and_then(|mut r| r.body_mut().with_config().limit(LONGEST_ANSWER as u64).read_to_vec())
        .map_err(failed)?;
    let pages: Vec<Page> = serde_json::from_slice(&list).map_err(failed)?;
    // Other programs use this port too.
    let page = pages
        .iter()
        .find(|p| p.title == "SharedJSContext" && p.url.starts_with("https://steamloopback.host/"))
        .ok_or_else(|| Error::new("Steam's window was not found"))?;
    // Only the page's name is taken from the answer, never another computer's address.
    let name = page.socket.rsplit('/').next().unwrap_or_default();
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&address, PATIENCE).map_err(failed)?;
    stream.set_read_timeout(Some(PATIENCE)).map_err(failed)?;
    stream.set_write_timeout(Some(PATIENCE)).map_err(failed)?;
    let limits = WebSocketConfig::default().max_message_size(Some(LONGEST_ANSWER)).max_frame_size(Some(LONGEST_ANSWER));
    let url = format!("ws://127.0.0.1:{port}/devtools/page/{name}");
    tungstenite::client::client_with_config(url, stream, Some(limits)).map(|(socket, _)| socket).map_err(failed)
}

/// Checks the title as well, because another account may be signed in.
fn script(picture: &Shown) -> Result<String> {
    let bytes = files::read(&picture.file)?.ok_or_else(|| Error::at(&picture.file, "missing"))?;
    let extension = art::extension(&bytes).ok_or_else(|| Error::at(&picture.file, "not a picture"))?;
    // Steam's own numbers.
    let place = match picture.kind {
        Kind::Cover => 0,
        Kind::Hero => 1,
        Kind::Logo => 2,
        Kind::Wide => 3,
        // Part of the shortcut itself, so Steam has to start again for it.
        Kind::Icon => return Err(Error::new("a running Steam takes no icons")),
    };
    let (id, title) = (picture.app_id, json!(picture.title));
    let data = BASE64_STANDARD.encode(&bytes);
    Ok(format!(
        "(async () => {{ const game = appStore.GetAppOverviewByAppID({id}); \
         if (!game || game.display_name !== {title}) return false; \
         await SteamClient.Apps.SetCustomArtworkForApp({id}, \"{data}\", \"{extension}\", {place}); \
         return true; }})()"
    ))
}

fn answer(steam: &mut WebSocket<TcpStream>, number: u32) -> Result<Value> {
    // Steam may mention other things in between, but not for ever.
    for _ in 0..100 {
        if let Message::Text(text) = steam.read().map_err(failed)? {
            let value: Value = serde_json::from_str(&text).map_err(failed)?;
            if value.get("id") == Some(&json!(number)) {
                return Ok(value);
            }
        }
    }
    Err(Error::new("Steam did not answer"))
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::new(format!("the running Steam could not be asked: {e}"))
}
