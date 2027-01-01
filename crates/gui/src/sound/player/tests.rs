//! Against a pretend sound server. Nothing here makes a noise.

use super::super::Moment;
use super::*;
use pulseaudio::protocol::{self, AuthReply, Command, CreatePlaybackStreamReply, MAX_VERSION, SetClientNameReply};
use std::io::{BufReader, Read, Write};
use std::os::unix::net::UnixListener;
use std::sync::mpsc::{SyncSender, sync_channel};
use std::thread::JoinHandle;

/// Quick, so that the tests are.
const LIMITS: Limits = Limits {
    answer: Duration::from_millis(150),
    awake: Duration::from_millis(600),
    ask: Duration::from_millis(200),
    rest: Duration::from_millis(300),
    retry: Duration::from_millis(400),
    tick: Duration::from_millis(10),
};

#[derive(Clone, Copy, PartialEq)]
enum Server {
    Plays,
    Refuses,
    /// Takes the connection and says nothing.
    Silent,
    /// Says hello and then nothing more.
    HangsAtTheStream,
    /// Asks for samples this often and then never again.
    Stops(usize),
    /// The same, and then it closes the connection.
    Closes(usize),
    /// Needs this many milliseconds before it asks a second time.
    WakesAfter(u64),
}

/// What happened in one connection.
#[derive(Debug, Default)]
struct Told {
    cookie: Vec<u8>,
    /// Everything that it was asked to do, by name.
    asked: Vec<String>,
    /// The left side of what was heard.
    heard: Vec<i16>,
}

struct Room {
    folder: tempfile::TempDir,
    cues: Option<SyncSender<Cue>>,
    wanted: Wanted,
    player: Option<JoinHandle<()>>,
    /// One for each connection, when it has ended.
    ended: std::sync::mpsc::Receiver<Told>,
    /// Set once the server got something that is not silence.
    is_loud: Arc<AtomicBool>,
}

impl Room {
    /// All sounds are calculated before, so that a busy machine does not make them late.
    fn new(server: Option<Server>) -> Self {
        Self::with_cookie(server, None)
    }

    fn with_cookie(server: Option<Server>, cookie: Option<&[u8]>) -> Self {
        for moment in [Moment::Move, Moment::Choose, Moment::Done] {
            ready(moment);
        }
        let folder = tempfile::tempdir().unwrap();
        let (socket, file) = (folder.path().join("native"), folder.path().join("cookie"));
        if let Some(cookie) = cookie {
            std::fs::write(&file, cookie).unwrap();
        }
        let (tell, ended) = std::sync::mpsc::channel();
        let is_loud = Arc::new(AtomicBool::new(false));
        if let Some(server) = server {
            let listener = UnixListener::bind(&socket).unwrap();
            let is_loud = is_loud.clone();
            std::thread::spawn(move || {
                for connection in listener.incoming() {
                    let (tell, is_loud) = (tell.clone(), is_loud.clone());
                    std::thread::spawn(move || {
                        let mut told = Told::default();
                        // Ends with an error when the other side hangs up.
                        let _ = serve(server, connection.unwrap(), &mut told, &is_loud);
                        let _ = tell.send(told);
                    });
                }
            });
        }
        let place = move || Some(Place { socket: socket.clone(), cookie: file.exists().then(|| file.clone()) });
        let player = Player::new(place, LIMITS);
        let (cues, receive) = sync_channel(4);
        let wanted = Wanted::new(true.into());
        let flag = wanted.clone();
        let player = std::thread::spawn(move || player.run(&receive, &flag));
        Self { folder, cues: Some(cues), wanted, player: Some(player), ended, is_loud }
    }

    fn play(&self, moment: Moment) {
        let until = Instant::now() + Duration::from_secs(1);
        self.cues.as_ref().unwrap().try_send(Cue { moment, strength: 1.0, until }).unwrap();
    }

    fn until_heard(&self) {
        let start = Instant::now();
        while !self.is_loud.load(Ordering::Relaxed) {
            assert!(start.elapsed() < Duration::from_secs(5), "nothing is heard");
            nap(5);
        }
    }

    fn told(&self) -> Told {
        self.ended.recv_timeout(Duration::from_secs(5)).expect("the connection should have ended")
    }

    fn is_connected(&self) -> bool {
        self.ended.try_recv().is_err()
    }

    /// As when sounds are turned off. The player has to end soon.
    fn hang_up(&mut self) {
        self.wanted.store(false, Ordering::Relaxed);
        self.cues = None;
        let (start, player) = (Instant::now(), self.player.take().unwrap());
        while !player.is_finished() {
            assert!(start.elapsed() < Duration::from_secs(2), "the player should have ended");
            nap(5);
        }
        player.join().unwrap();
    }
}

fn nap(ms: u64) {
    std::thread::sleep(Duration::from_millis(ms));
}

fn serve(
    server: Server,
    socket: UnixStream,
    told: &mut Told,
    is_loud: &AtomicBool,
) -> Result<(), Box<dyn std::error::Error>> {
    let (mut read, mut write) = (BufReader::new(socket.try_clone()?), socket);
    let mut rounds = 0;
    loop {
        let about = protocol::read_descriptor(&mut read)?;
        let mut body = vec![0; about.length as usize];
        read.read_exact(&mut body)?;
        if about.channel != u32::MAX {
            told.heard.extend(body.chunks_exact(4).map(|frame| i16::from_le_bytes([frame[0], frame[1]])));
            rounds += 1;
            is_loud.fetch_or(is_heard(told), Ordering::Relaxed);
            match server {
                Server::Closes(most) if rounds >= most => return Ok(()),
                Server::Stops(most) if rounds >= most => continue,
                Server::WakesAfter(ms) if rounds == 1 => nap(ms),
                _ => nap(5),
            }
            let more = Command::Request(protocol::Request { channel: about.channel, length: 1920 });
            protocol::write_command_message(&mut write, u32::MAX, &more, MAX_VERSION)?;
            continue;
        }
        let (number, command) = Command::read_tag_prefixed(&mut body.as_slice(), MAX_VERSION)?;
        told.asked.push(format!("{:?}", command.tag()));
        match command {
            _ if server == Server::Silent => {}
            _ if server == Server::Refuses => {
                protocol::write_error(&mut write, number, &protocol::PulseError::AccessDenied)?;
            }
            Command::Auth(about) => {
                told.cookie = about.cookie;
                let reply = AuthReply { version: MAX_VERSION, ..AuthReply::default() };
                protocol::write_reply_message(&mut write, number, &reply, MAX_VERSION)?;
            }
            Command::SetClientName(_) => {
                protocol::write_reply_message(&mut write, number, &SetClientNameReply { client_id: 1 }, MAX_VERSION)?;
            }
            Command::CreatePlaybackStream(_) if server == Server::HangsAtTheStream => {}
            Command::CreatePlaybackStream(about) => {
                assert_eq!((about.sample_spec.sample_rate, about.sample_spec.channels), (48_000, 2));
                let reply = CreatePlaybackStreamReply {
                    requested_bytes: about.buffer_attr.target_length,
                    buffer_attr: about.buffer_attr,
                    sample_spec: about.sample_spec,
                    channel_map: about.channel_map,
                    ..CreatePlaybackStreamReply::default()
                };
                protocol::write_reply_message(&mut write, number, &reply, MAX_VERSION)?;
            }
            _ => protocol::write_ack_message(&mut write, number)?,
        }
        write.flush()?;
    }
}

fn is_heard(told: &Told) -> bool {
    told.heard.iter().any(|s| s.abs() > 300)
}

#[test]
fn a_sound_is_heard_and_the_connection_ends_after_a_rest() {
    let mut room = Room::new(Some(Server::Plays));
    room.play(Moment::Move);
    nap(250);
    assert!(room.is_connected(), "the next sound should come at once");
    room.play(Moment::Move);
    let told = room.told();
    assert!(is_heard(&told));
    let begins = told.heard.iter().position(|s| *s != 0).unwrap();
    assert!(begins >= 960, "the first 20 ms only fill the server's store");
    room.play(Moment::Move);
    assert!(is_heard(&room.told()), "and it comes back for the next one");
    room.hang_up();
}

#[test]
fn it_only_ever_says_hello_and_plays() {
    let room = Room::new(Some(Server::Plays));
    room.play(Moment::Move);
    let told = room.told();
    // Nothing about volumes, outputs or profiles.
    assert_eq!(told.asked[..3], ["Auth", "SetClientName", "CreatePlaybackStream"]);
    assert!(told.asked[3..].iter().all(|what| what == "DeletePlaybackStream"), "{:?}", told.asked);
}

#[test]
fn a_sound_ends_softly_and_soon_when_it_is_not_wanted_any_more() {
    let mut room = Room::new(Some(Server::Plays));
    room.play(Moment::Done);
    room.until_heard();
    room.hang_up();
    let told = room.told();
    let loud = told.heard.iter().rposition(|s| s.abs() > 300).unwrap();
    assert!(told.heard.len() - loud < 48 * 1000, "it does not go on after that");
    assert_eq!(told.heard.last(), Some(&0));
}

#[test]
fn the_cookie_is_sent_and_zeros_if_there_is_none() {
    for (cookie, sent) in [(Some(&[7; 256][..]), [7; 256]), (None, [0; 256]), (Some(&[][..]), [0; 256])] {
        let room = Room::with_cookie(Some(Server::Plays), cookie);
        room.play(Moment::Move);
        assert_eq!(room.told().cookie, sent);
    }
}

#[test]
fn without_a_server_there_is_silence_and_nothing_else() {
    let mut room = Room::new(None);
    room.play(Moment::Choose);
    nap(50);
    room.play(Moment::Choose);
    room.hang_up();
    // A file that is no socket.
    let mut room = Room::new(None);
    std::fs::write(room.folder.path().join("native"), "").unwrap();
    room.play(Moment::Choose);
    nap(50);
    room.hang_up();
}

#[test]
fn a_server_that_does_not_help_is_left_soon() {
    for server in [Server::Refuses, Server::Silent, Server::HangsAtTheStream, Server::Stops(2), Server::Closes(3)] {
        let mut room = Room::new(Some(server));
        let start = Instant::now();
        room.play(Moment::Done);
        room.told();
        assert!(start.elapsed() < Duration::from_millis(900), "{:?}", start.elapsed());
        room.hang_up();
    }
}

#[test]
fn after_a_failure_it_tries_again_but_not_at_once() {
    let room = Room::new(Some(Server::Refuses));
    room.play(Moment::Choose);
    room.told();
    room.play(Moment::Choose);
    nap(100);
    assert!(room.is_connected(), "no second try yet");
    nap(600);
    room.play(Moment::Choose);
    room.told();
}

#[test]
fn an_output_that_wakes_slowly_is_waited_for() {
    let room = Room::new(Some(Server::WakesAfter(400)));
    room.play(Moment::Choose);
    nap(450);
    room.play(Moment::Choose);
    assert!(is_heard(&room.told()));
}

#[test]
fn nothing_is_left_running() {
    let count = |what: &str| std::fs::read_dir(format!("/proc/self/{what}")).unwrap().count();
    // In a process of its own, because the other tests come and go.
    if std::env::var_os("COUNT_THREADS").is_none() {
        let name = "sound::player::tests::nothing_is_left_running";
        let mut test = std::process::Command::new(std::env::current_exe().unwrap());
        let output = test.args([name, "--exact", "--nocapture"]).env("COUNT_THREADS", "1").output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        return;
    }
    for server in [Server::Plays, Server::HangsAtTheStream, Server::Stops(2)] {
        let mut room = Room::new(Some(server));
        nap(20);
        // With the player, before it has connected.
        let before = (count("task"), count("fd"));
        room.play(Moment::Move);
        room.told();
        let start = Instant::now();
        while (count("task"), count("fd")) != before {
            assert!(start.elapsed() < Duration::from_secs(3), "{:?} {before:?}", (count("task"), count("fd")));
            nap(5);
        }
        room.hang_up();
    }
}

#[test]
fn only_one_player_at_a_time_tries_to_connect() {
    // A server that hangs for long can hold a connection up before any limit counts.
    let (tries, go) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let place = {
        let (tries, go, count) = (tries.clone(), go.clone(), count.clone());
        move || {
            count.fetch_add(1, Ordering::Relaxed);
            tries.store(true, Ordering::Relaxed);
            while !go.load(Ordering::Relaxed) {
                nap(1);
            }
            None
        }
    };
    let player = Arc::new(Player::new(place, LIMITS));
    let begin = || {
        let (send, receive) = sync_channel(4);
        let (player, until) = (player.clone(), Instant::now() + Duration::from_secs(1));
        send.try_send(Cue { moment: Moment::Move, strength: 1.0, until }).unwrap();
        // Nobody sends any more, so it ends after this cue.
        std::thread::spawn(move || player.run(&receive, &Wanted::new(true.into())))
    };
    let first = begin();
    while !tries.load(Ordering::Relaxed) {
        nap(1);
    }
    for later in [begin(), begin(), begin()] {
        later.join().unwrap();
    }
    assert!(!first.is_finished());
    go.store(true, Ordering::Relaxed);
    first.join().unwrap();
    assert_eq!(count.load(Ordering::Relaxed), 1);
}
