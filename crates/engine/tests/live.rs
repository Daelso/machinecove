#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use machinecove_engine::art::Kind;
use machinecove_engine::live::{Shown, show};
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::thread::JoinHandle;
use tungstenite::Message;

const STEAM: &str = "https://steamloopback.host/routes/library/home";

/// A pretend Steam window. It hands back the scripts it was asked to run.
fn window(url: &'static str, answers: Vec<Value>) -> (u16, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let run = move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.read(&mut [0; 4096]).unwrap();
        // The address of another computer, which must not be used.
        let list = json!([
            {"title": "Steam Big Picture Mode", "url": "about:blank"},
            {"title": "SharedJSContext", "url": url, "webSocketDebuggerUrl": "ws://192.0.2.1:9/devtools/page/AB12"},
        ])
        .to_string();
        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{list}", list.len()).unwrap();
        drop(stream);
        if answers.is_empty() {
            return vec![];
        }
        let mut socket = tungstenite::accept(listener.accept().unwrap().0).unwrap();
        let mut asked = vec![];
        for value in answers {
            let Ok(Message::Text(question)) = socket.read() else { break };
            let question: Value = serde_json::from_str(&question).unwrap();
            asked.push(question["params"]["expression"].as_str().unwrap().to_string());
            socket.send(Message::text(r#"{"method":"Runtime.consoleAPICalled"}"#)).unwrap();
            let answer = json!({"id": question["id"], "result": {"result": {"value": value}}});
            socket.send(Message::text(answer.to_string())).unwrap();
        }
        asked
    };
    (port, std::thread::spawn(run))
}

fn pictures(folder: &Path) -> Vec<Shown> {
    let shown = |kind, name: &str, bytes: &[u8]| {
        let file = folder.join(name);
        std::fs::write(&file, bytes).unwrap();
        Shown { app_id: 4_000_000_001, title: "Say \"Hi\"".into(), kind, file }
    };
    vec![shown(Kind::Cover, "p.jpg", &[0xff, 0xd8, 0xff, 0xe0]), shown(Kind::Wide, "w.png", b"\x89PNG\r\n\x1a\n")]
}

#[test]
fn a_listening_steam_gets_every_picture() {
    let dir = tempfile::tempdir().unwrap();
    let (port, steam) = window(STEAM, vec![json!(true), json!(true)]);
    show(port, &pictures(dir.path())).unwrap();
    let asked = steam.join().unwrap();
    assert!(asked[0].contains(r#"SetCustomArtworkForApp(4000000001, "/9j/4A==", "jpg", 0)"#), "{}", asked[0]);
    assert!(asked[0].contains(r#"game.display_name !== "Say \"Hi\"""#), "{}", asked[0]);
    assert!(asked[1].contains(r#""png", 3)"#), "{}", asked[1]);
}

#[test]
fn a_refusal_is_noticed() {
    let dir = tempfile::tempdir().unwrap();
    let (port, steam) = window(STEAM, vec![json!(false)]);
    assert!(show(port, &pictures(dir.path())).is_err());
    assert_eq!(steam.join().unwrap().len(), 1);
}

#[test]
fn another_program_on_the_port_is_left_alone() {
    let dir = tempfile::tempdir().unwrap();
    let (port, other) = window("https://example.com/", vec![]);
    assert!(show(port, &pictures(dir.path())).is_err());
    other.join().unwrap();
    assert!(show(port, &pictures(dir.path())).is_err(), "nobody listens any more");
}
