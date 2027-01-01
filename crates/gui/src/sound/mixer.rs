//! What is heard next. Everything here is told the time, so that it can be tested without waiting or listening.

use super::notes::RATE;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Steps that follow each other faster than this come from a held direction.
const HELD: Duration = Duration::from_millis(150);
/// The sounds of moving never follow each other faster than this.
const APART: Duration = Duration::from_millis(95);
/// How many samples a sound takes to go away: 12 milliseconds, which is quick and does not click.
const FADE: usize = RATE as usize * 12 / 1000;
/// Left and right, 16 bits each.
pub const FRAME: usize = 4;

/// Keeps a held direction from turning into noise.
#[derive(Debug, Default)]
pub struct Pace {
    step: Option<Instant>,
    sound: Option<Instant>,
}

impl Pace {
    /// How strong the sound of a step is now, if it has one.
    pub fn strength(&mut self, now: Instant) -> Option<f32> {
        let within = |last: Option<Instant>, time| last.is_some_and(|last| now.saturating_duration_since(last) < time);
        let is_held = within(self.step.replace(now), HELD);
        if within(self.sound, APART) {
            return None;
        }
        self.sound = Some(now);
        Some(if is_held { 0.5 } else { 1.0 })
    }
}

struct Voice {
    samples: Arc<[f32]>,
    at: usize,
    strength: f32,
    /// How many samples are left of its fade, once it has to go.
    fade: Option<usize>,
}

impl Voice {
    fn next(&mut self) -> f32 {
        let sample = self.samples.get(self.at).copied().unwrap_or(0.0) * self.strength;
        self.at += 1;
        match &mut self.fade {
            None => sample,
            Some(left) => {
                let part = *left as f32 / FADE as f32;
                *left = left.saturating_sub(1);
                sample * part
            }
        }
    }

    fn is_over(&self) -> bool {
        self.at >= self.samples.len() || self.fade == Some(0)
    }
}

/// Plays one sound at a time.
#[derive(Default)]
pub struct Mixer {
    /// What begins when samples are asked for, unless it is too late by then.
    next: Option<(Voice, Instant)>,
    /// The sound that is heard, and what is left of those before it.
    voices: Vec<Voice>,
    last_ask: Option<Instant>,
    is_playing: bool,
    last_sound: Option<Instant>,
}

impl Mixer {
    /// Plays this instead of what is heard now, if that can begin until then.
    pub fn start(&mut self, samples: Arc<[f32]>, strength: f32, until: Instant) {
        self.next = Some((Voice { samples, at: 0, strength, fade: None }, until));
    }

    /// Writes what is heard from now on. If sound is not wanted, what is heard goes away and nothing new begins.
    pub fn fill(&mut self, now: Instant, wanted: bool, out: &mut [u8]) {
        // The first time, the server only fills its store. It may be long until the output is awake and plays that.
        self.is_playing = self.last_ask.replace(now).is_some();
        if !wanted {
            self.next = None;
            self.fade();
        } else if self.is_playing
            && let Some((voice, until)) = self.next.take()
            && now <= until
        {
            self.fade();
            self.voices.push(voice);
        }
        if !self.voices.is_empty() {
            self.last_sound = Some(now);
        }
        let mut frames = out.chunks_exact_mut(FRAME);
        for frame in &mut frames {
            let sum: f32 = self.voices.iter_mut().map(Voice::next).sum();
            self.voices.retain(|voice| !voice.is_over());
            let [a, b] = ((sum.clamp(-1.0, 1.0) * f32::from(i16::MAX)) as i16).to_le_bytes();
            frame.copy_from_slice(&[a, b, a, b]);
        }
        frames.into_remainder().fill(0);
    }

    fn fade(&mut self) {
        for voice in &mut self.voices {
            voice.fade.get_or_insert(FADE);
        }
    }

    pub fn is_silent(&self) -> bool {
        self.next.is_none() && self.voices.is_empty()
    }

    /// Whether what was handed out first is being played.
    pub fn is_playing(&self) -> bool {
        self.is_playing
    }

    /// When samples of a sound were last handed out.
    pub fn last_sound(&self) -> Option<Instant> {
        self.last_sound
    }

    /// When the server last asked for samples.
    pub fn last_ask(&self) -> Option<Instant> {
        self.last_ask
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: u64) -> Duration {
        Duration::from_millis(ms)
    }

    /// The left side of this many milliseconds, fetched 5 at a time as a sound server does.
    fn hear(mixer: &mut Mixer, from: Instant, all: u64, wanted: bool) -> Vec<i16> {
        let mut heard = Vec::new();
        for step in 0..all / 5 {
            let mut out = vec![0xaa; 240 * FRAME];
            mixer.fill(from + ms(5 * step), wanted, &mut out);
            for frame in out.chunks(FRAME) {
                assert_eq!(frame[..2], frame[2..], "the same on both sides");
                heard.push(i16::from_le_bytes([frame[0], frame[1]]));
            }
        }
        heard
    }

    fn flat(ms: usize, height: f32) -> Arc<[f32]> {
        vec![height; 48 * ms].into()
    }

    /// One that the server has begun to play.
    fn running(now: Instant) -> Mixer {
        let mut mixer = Mixer::default();
        assert!(hear(&mut mixer, now, 10, true).iter().all(|s| *s == 0), "silence until there is something");
        mixer
    }

    #[test]
    fn single_steps_are_heard_in_full() {
        let (mut pace, start) = (Pace::default(), Instant::now());
        for step in 0..5 {
            assert_eq!(pace.strength(start + ms(step * 200)), Some(1.0));
        }
    }

    #[test]
    fn a_held_direction_gets_softer_and_never_faster_than_about_ten_a_second() {
        // As in `pad.rs`.
        let mut steps = vec![0, 340];
        steps.extend((1..=5).map(|i| 340 + i * 105));
        while steps.last().unwrap() + 60 <= 3000 {
            steps.push(steps.last().unwrap() + 60);
        }
        let (mut pace, start) = (Pace::default(), Instant::now());
        let heard: Vec<(u64, f32)> =
            steps.iter().filter_map(|at| Some((*at, pace.strength(start + ms(*at))?))).collect();
        assert!(heard.windows(2).all(|two| two[1].0 - two[0].0 >= 95), "{heard:?}");
        assert!((20..=28).contains(&heard.len()), "{}", heard.len());
        assert_eq!(heard[..2], [(0, 1.0), (340, 1.0)]);
        assert!(heard[2..].iter().all(|(_, strength)| *strength == 0.5), "{heard:?}");
        assert_eq!(pace.strength(start + ms(3400)), Some(1.0), "a new press is a new press");
    }

    #[test]
    fn a_sound_waits_until_the_server_really_plays() {
        let (mut mixer, now) = (Mixer::default(), Instant::now());
        mixer.start(flat(20, 0.5), 1.0, now + ms(150));
        let heard = hear(&mut mixer, now, 40, true);
        assert!(heard[..240].iter().all(|s| *s == 0), "the first time it only asks");
        assert!(heard[240..1200].iter().all(|s| *s == 16383), "{:?}", &heard[240..250]);
        assert!(heard[1200..].iter().all(|s| *s == 0), "and then silence");
    }

    #[test]
    fn a_sound_that_would_come_too_late_is_dropped() {
        let (mut mixer, now) = (Mixer::default(), Instant::now());
        mixer.start(flat(20, 0.5), 1.0, now + ms(150));
        hear(&mut mixer, now, 5, true);
        // The output took its time to wake up.
        assert!(hear(&mut mixer, now + ms(151), 50, true).iter().all(|s| *s == 0));
        assert_eq!(mixer.last_sound(), None);
    }

    #[test]
    fn a_new_sound_fades_the_one_before_it() {
        let now = Instant::now();
        let mut mixer = running(now);
        mixer.start(flat(500, 0.5), 1.0, now + ms(150));
        assert!(hear(&mut mixer, now, 20, true).iter().all(|s| *s == 16383));
        mixer.start(flat(500, 0.0), 1.0, now + ms(170));
        let heard = hear(&mut mixer, now + ms(20), 30, true);
        assert!(heard.windows(2).all(|two| two[0] >= two[1] && two[0] - two[1] < 60), "it goes down without a jump");
        assert!(heard[240] > 0 && heard[48 * 12..].iter().all(|s| *s == 0), "within 12 ms");
    }

    #[test]
    fn what_is_not_wanted_any_more_fades_and_nothing_new_begins() {
        let now = Instant::now();
        let mut mixer = running(now);
        mixer.start(flat(500, 0.5), 1.0, now + ms(150));
        hear(&mut mixer, now, 20, true);
        mixer.start(flat(500, 0.5), 1.0, now + ms(170));
        assert!(!mixer.is_silent());
        let heard = hear(&mut mixer, now + ms(20), 30, false);
        assert!(heard[0] > 15000 && heard[48 * 12..].iter().all(|s| *s == 0));
        assert!(mixer.is_silent());
    }

    #[test]
    fn strength_counts_and_nothing_goes_over_the_top() {
        let now = Instant::now();
        for (strength, most) in [(0.5, 8191), (9.0, i16::MAX)] {
            let mut mixer = running(now);
            mixer.start(flat(20, 0.5), strength, now + ms(150));
            assert_eq!(hear(&mut mixer, now, 10, true)[0], most);
        }
    }

    #[test]
    fn it_knows_when_something_was_last_heard_and_asked_for() {
        let now = Instant::now();
        let mut mixer = running(now);
        assert!(mixer.is_playing() && !Mixer::default().is_playing());
        assert_eq!((mixer.last_sound(), mixer.last_ask()), (None, Some(now + ms(5))));
        mixer.start(flat(20, 0.5), 1.0, now + ms(150));
        hear(&mut mixer, now + ms(10), 100, true);
        assert_eq!(mixer.last_ask(), Some(now + ms(105)));
        assert_eq!(mixer.last_sound(), Some(now + ms(25)));
    }
}
