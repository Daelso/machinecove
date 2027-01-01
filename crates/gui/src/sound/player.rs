//! Plays cues through the sound server of the desktop: PipeWire or PulseAudio, which both answer at the same socket.
//! Opens a connection for the first sound and ends it after a rest. Never touches a volume, an output or a profile.

use super::mixer::{FRAME, Mixer};
use super::notes::{RATE, ready};
use super::{Cue, Wanted};
use pulseaudio::protocol::stream::{BufferAttr, StreamFlags};
use pulseaudio::protocol::{ChannelMap, PlaybackStreamParams, SampleFormat, SampleSpec};
use pulseaudio::{AsPlaybackSource, Client, PlaybackStream};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;
use std::time::{Duration, Instant};

/// How many bytes the server keeps in store: 20 milliseconds.
const STORE: u32 = RATE / 50 * FRAME as u32;
/// As long as the cookie that a server expects.
const COOKIE: usize = 256;

/// Where the sound server is.
struct Place {
    socket: PathBuf,
    cookie: Option<PathBuf>,
}

impl Place {
    /// `None` if there is no sound server.
    fn of_this_user() -> Option<Self> {
        Some(Self { socket: pulseaudio::socket_path_from_env()?, cookie: pulseaudio::cookie_path_from_env() })
    }

    /// PipeWire does not care what is in the cookie, but refuses to talk without one.
    fn cookie(&self) -> Vec<u8> {
        let kept = self.cookie.as_ref().and_then(|file| std::fs::read(file).ok());
        kept.filter(|bytes| !bytes.is_empty()).unwrap_or_else(|| vec![0; COOKIE])
    }
}

/// How long things may take.
#[derive(Clone, Copy)]
struct Limits {
    /// Each answer while connecting.
    answer: Duration,
    /// From the first samples until the output is awake and plays them.
    awake: Duration,
    /// Between two times that the server asks for samples.
    ask: Duration,
    /// Without a sound, before the connection ends.
    rest: Duration,
    /// After a failure, before the next try.
    retry: Duration,
    /// How often all this is looked at.
    tick: Duration,
}

const LIMITS: Limits = Limits {
    answer: Duration::from_millis(500),
    awake: Duration::from_secs(5),
    ask: Duration::from_secs(1),
    rest: Duration::from_secs(5),
    retry: Duration::from_secs(5),
    tick: Duration::from_millis(100),
};

/// What all players of this program share.
pub struct Player {
    place: Box<dyn Fn() -> Option<Place> + Send + Sync>,
    limits: Limits,
    failed: Mutex<Option<Instant>>,
    /// Held while one of them connects.
    connects: Mutex<()>,
    has_told: AtomicBool,
}

impl Default for Player {
    fn default() -> Self {
        Self::new(Place::of_this_user, LIMITS)
    }
}

impl Player {
    fn new(place: impl Fn() -> Option<Place> + Send + Sync + 'static, limits: Limits) -> Self {
        Self {
            place: Box::new(place),
            limits,
            failed: Mutex::default(),
            connects: Mutex::default(),
            has_told: AtomicBool::new(false),
        }
    }

    /// Plays until nobody sends cues any more.
    pub fn run(&self, cues: &Receiver<Cue>, wanted: &Wanted) {
        let mut line: Option<Line> = None;
        loop {
            let cue = match &line {
                None => cues.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(_) => cues.recv_timeout(self.limits.tick),
            };
            match cue {
                Ok(cue) => {
                    if line.is_none() && wanted.load(Ordering::Relaxed) {
                        line = self.open(wanted);
                    }
                    if let Some(line) = &line {
                        // First, because the library's thread would wait for the lock.
                        let samples = ready(cue.moment);
                        lock(&line.mixer).start(samples, cue.strength, cue.until);
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            if line.as_ref().is_some_and(|line| line.is_stuck(&self.limits)) {
                line = None;
                self.fail("it stopped playing");
            }
            if line.as_ref().is_some_and(|line| line.is_resting(&self.limits)) {
                line = None;
            }
        }
        if let Some(line) = line {
            line.fade_out();
        }
    }

    fn open(&self, wanted: &Wanted) -> Option<Line> {
        // To connect can take for ever if the server hangs. Then that one waits, and no others with it.
        let _only_one = self.connects.try_lock().ok()?;
        let is_early = |failed: Instant| failed.elapsed() < self.limits.retry;
        if lock(&self.failed).is_some_and(is_early) {
            return None;
        }
        let place = (self.place)().ok_or_else(|| "there is none".to_string());
        match place.and_then(|place| Line::open(&place, wanted, &self.limits)) {
            Ok(line) => Some(line),
            Err(why) => {
                self.fail(&why);
                None
            }
        }
    }

    fn fail(&self, why: &str) {
        *lock(&self.failed) = Some(Instant::now());
        if !self.has_told.swap(true, Ordering::Relaxed) {
            eprintln!("There are no sounds now. The sound server could not be used: {why}");
        }
    }
}

/// Nothing that is kept behind a lock here can be left half done.
fn lock<T>(what: &Mutex<T>) -> MutexGuard<'_, T> {
    what.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Ends the connection, whoever else still holds it. Without this, the library's thread could wait in it for ever.
struct Cut(UnixStream);

impl Drop for Cut {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// An open connection that plays what the mixer says.
struct Line {
    // The first one to go.
    _cut: Cut,
    _stream: PlaybackStream,
    _client: Client,
    mixer: Arc<Mutex<Mixer>>,
    opened: Instant,
}

impl Line {
    fn open(place: &Place, wanted: &Wanted, limits: &Limits) -> Result<Self, String> {
        let socket = UnixStream::connect(&place.socket).map_err(|e| e.to_string())?;
        socket.set_read_timeout(Some(limits.answer)).map_err(|e| e.to_string())?;
        socket.set_write_timeout(Some(limits.answer)).map_err(|e| e.to_string())?;
        let cut = Cut(socket.try_clone().map_err(|e| e.to_string())?);
        let client = Client::new_unix(c"MachineCove", socket, Some(place.cookie())).map_err(|e| e.to_string())?;
        let mixer = Arc::new(Mutex::new(Mixer::default()));
        let source = {
            let (mixer, wanted) = (mixer.clone(), wanted.clone());
            move |out: &mut [u8]| {
                lock(&mixer).fill(Instant::now(), wanted.load(Ordering::Relaxed), out);
                out.len()
            }
        };
        let params = PlaybackStreamParams {
            sample_spec: SampleSpec { format: SampleFormat::S16Le, channels: 2, sample_rate: RATE },
            channel_map: ChannelMap::stereo(),
            // The server decides about all that is not said here.
            buffer_attr: BufferAttr {
                max_length: u32::MAX,
                target_length: STORE,
                pre_buffering: 0,
                minimum_request_length: u32::MAX,
                fragment_size: u32::MAX,
            },
            flags: StreamFlags { adjust_latency: true, ..StreamFlags::default() },
            ..PlaybackStreamParams::default()
        };
        let stream = within(limits.answer, client.create_playback_stream(params, source.as_playback_source()));
        let stream = stream.ok_or("it does not answer")?.map_err(|e| e.to_string())?;
        Ok(Self { _cut: cut, _stream: stream, _client: client, mixer, opened: Instant::now() })
    }

    /// The server asks for samples all the time. If it does not, the output is gone or the connection is.
    fn is_stuck(&self, limits: &Limits) -> bool {
        let mixer = lock(&self.mixer);
        let limit = if mixer.is_playing() { limits.ask } else { limits.awake };
        mixer.last_ask().unwrap_or(self.opened).elapsed() > limit
    }

    fn is_resting(&self, limits: &Limits) -> bool {
        let mixer = lock(&self.mixer);
        mixer.is_silent() && mixer.last_sound().unwrap_or(self.opened).elapsed() > limits.rest
    }

    /// Waits until the last sound has faded, which takes a moment because it is not wanted any more.
    fn fade_out(self) {
        const STEP: Duration = Duration::from_millis(5);
        for _ in 0..20 {
            if lock(&self.mixer).is_silent() {
                break;
            }
            std::thread::sleep(STEP);
        }
        // What the server still has in store.
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

/// Waits for this, but not longer than that. The library itself has no limit.
fn within<T>(limit: Duration, future: impl Future<Output = T>) -> Option<T> {
    let (mut future, end) = (pin!(future), Instant::now() + limit);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    loop {
        if let Poll::Ready(done) = future.as_mut().poll(&mut Context::from_waker(&waker)) {
            return Some(done);
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return None;
        }
        std::thread::park_timeout(left);
    }
}

#[cfg(test)]
#[path = "player/tests.rs"]
mod tests;
