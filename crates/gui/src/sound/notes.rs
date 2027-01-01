//! The sounds themselves: soft round notes, like a buoy in a quiet cove. All are calculated, so there are no files.

use super::Moment;
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, OnceLock};

/// Samples in a second.
pub const RATE: u32 = 48_000;
/// How loud all of them are together. Chosen by ear, next to Steam's own sounds.
const LEVEL: f32 = 1.0;

/// The same as [`samples`], calculated only once.
pub fn ready(moment: Moment) -> Arc<[f32]> {
    static ALL: [OnceLock<Arc<[f32]>>; 7] = [const { OnceLock::new() }; 7];
    let all = || samples(moment).into();
    ALL.get(moment as usize).map_or_else(all, |one| one.get_or_init(all).clone())
}

/// What is heard, from -1 to 1.
fn samples(moment: Moment) -> Vec<f32> {
    let (sound, loud) = match moment {
        Moment::Move => (Sound::new(170.0).tone(0.0, 587.3, 0.028, 1.0), -33.0),
        Moment::Choose => (Sound::new(420.0).tone(0.0, 587.3, 0.050, 0.8).tone(62.0, 880.0, 0.085, 1.0), -28.0),
        Moment::Back => (Sound::new(380.0).tone(0.0, 587.3, 0.045, 0.8).tone(62.0, 440.0, 0.075, 1.0), -29.0),
        Moment::On => (Sound::new(330.0).glide(660.0, 988.0, 0.065), -29.0),
        Moment::Off => (Sound::new(330.0).glide(660.0, 494.0, 0.060), -30.0),
        Moment::Done => {
            let sea = Sound::new(1700.0).sea(1500.0, 0.30);
            let notes = [(0.0, 587.3, 0.7), (130.0, 740.0, 0.7), (260.0, 880.0, 0.8), (420.0, 1174.7, 0.9)];
            (notes.into_iter().fold(sea, |sound, (at, pitch, amp)| sound.tone(at, pitch, 0.30, amp)), -27.0)
        }
        Moment::Failed => (Sound::new(620.0).tone(0.0, 311.1, 0.085, 1.0).tone(160.0, 233.1, 0.130, 1.1), -27.0),
    };
    sound.in_the_cove().at_loudness(LEVEL * 10f32.powf(loud / 20.0))
}

fn count(ms: f32) -> usize {
    (ms / 1000.0 * RATE as f32).round() as usize
}

/// How fast a filter follows, for one that lets through what is below this pitch.
fn follow(pitch: f32) -> f32 {
    1.0 - (-TAU * pitch / RATE as f32).exp()
}

/// From 0 to 1 over this many seconds, without a corner that would click.
fn rise(t: f32, over: f32) -> f32 {
    if t >= over { 1.0 } else { 0.5 - 0.5 * (t / over * PI).cos() }
}

struct Sound(Vec<f32>);

impl Sound {
    fn new(ms: f32) -> Self {
        Self(vec![0.0; count(ms)])
    }

    /// Adds what `f` gives for each second from `at` milliseconds on.
    fn add(mut self, at: f32, f: impl Fn(f32) -> f32) -> Self {
        for (i, sample) in self.0.iter_mut().skip(count(at)).enumerate() {
            *sample += f(i as f32 / RATE as f32);
        }
        self
    }

    /// A round note that fades within some times `tau` seconds.
    fn tone(self, at: f32, pitch: f32, tau: f32, amp: f32) -> Self {
        [(1.0, 1.0, 1.0), (2.0, 0.16, 0.5), (3.0, 0.05, 0.3)].into_iter().fold(self, |sound, (times, part, lasts)| {
            sound
                .add(at, |t| amp * part * rise(t, 0.006) * (-t / (tau * lasts)).exp() * (TAU * pitch * times * t).sin())
        })
    }

    /// A note that slides from one pitch to another.
    fn glide(self, from: f32, to: f32, tau: f32) -> Self {
        const SLIDE: f32 = 0.022;
        self.add(0.0, |t| {
            let turns = to * t + (from - to) * SLIDE * (1.0 - (-t / SLIDE).exp());
            rise(t, 0.004) * (-t / tau).exp() * ((TAU * turns).sin() + 0.12 * (2.0 * TAU * turns).sin())
        })
    }

    /// A wave that comes and goes: noise without its highs and lows.
    fn sea(mut self, ms: f32, amp: f32) -> Self {
        let all = count(ms) as f32;
        let (mut seed, mut once, mut twice, mut low) = (0x9E37_79B9u32, 0.0, 0.0, 0.0);
        for (i, sample) in self.0.iter_mut().take(count(ms)).enumerate() {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            let white = seed as f32 / u32::MAX as f32 * 2.0 - 1.0;
            once += follow(700.0) * (white - once);
            twice += follow(700.0) * (once - twice);
            low += follow(180.0) * (twice - low);
            *sample += amp * 2.5 * (i as f32 / all * PI).sin().powi(2) * (twice - low);
        }
        self
    }

    /// A few soft echoes, as from the walls of a cove.
    fn in_the_cove(self) -> Self {
        let mut low = 0.0;
        let echoes = [(17.0, 0.5), (29.0, 0.38), (47.0, 0.28), (71.0, 0.18)];
        let wet = |(i, sample): (usize, &f32)| {
            let before = |ms| i.checked_sub(count(ms)).and_then(|at| self.0.get(at)).copied().unwrap_or(0.0);
            let echo: f32 = echoes.iter().map(|(ms, part)| part * before(*ms)).sum();
            low += 0.25 * (echo - low);
            sample + 0.45 * low
        };
        Self(self.0.iter().enumerate().map(wet).collect())
    }

    /// As loud as asked, and silent at the end.
    fn at_loudness(self, wanted: f32) -> Vec<f32> {
        let (all, strength) = (self.0.len(), wanted / loudness(&self.0).max(1e-6));
        let fade = count(12.0) as f32;
        let end = |(i, sample): (usize, f32)| sample * strength * ((all - 1 - i) as f32 / fade).min(1.0);
        self.0.into_iter().enumerate().map(end).collect()
    }
}

/// The loudest 40 milliseconds, without most of the lows, which ears and small speakers hardly notice.
fn loudness(samples: &[f32]) -> f32 {
    let mut low = 0.0;
    let heard = samples.iter().map(|sample| {
        low += follow(350.0) * (sample - low);
        (sample - 0.7 * low).powi(2)
    });
    let heard: Vec<f32> = heard.collect();
    let tens: Vec<f32> = heard.chunks(count(10.0)).map(|ten| ten.iter().sum()).collect();
    let most = tens.windows(4).map(|four| four.iter().sum::<f32>()).fold(0.0, f32::max);
    (most / count(40.0) as f32).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALL: [Moment; 7] =
        [Moment::Move, Moment::Choose, Moment::Back, Moment::On, Moment::Off, Moment::Done, Moment::Failed];

    fn peak(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |most, s| most.max(s.abs()))
    }

    #[test]
    fn each_sound_is_as_short_as_it_should_be() {
        for (moment, ms) in ALL.into_iter().zip([170, 420, 380, 330, 330, 1700, 620]) {
            assert_eq!(samples(moment).len(), ms * RATE as usize / 1000, "{moment:?}");
        }
    }

    #[test]
    fn a_sound_starts_at_once_and_without_a_click() {
        for moment in ALL {
            let all = samples(moment);
            let loud = all.iter().position(|s| s.abs() > peak(&all) / 4.0).unwrap();
            assert!(loud < RATE as usize / 200, "{moment:?} starts after {loud} samples");
            assert!(all[0].abs() < 0.001 && all.last().unwrap().abs() < 0.001, "{moment:?}");
            let jump = all.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
            assert!(jump < 0.03, "{moment:?} jumps by {jump}");
        }
    }

    #[test]
    fn all_are_quiet_and_moving_is_the_quietest() {
        let of_move = loudness(&samples(Moment::Move));
        for moment in ALL {
            let all = samples(moment);
            assert!(all.iter().all(|s| s.is_finite()) && peak(&all) < 0.15, "{moment:?}: {}", peak(&all));
            assert!(loudness(&all) > 0.01, "{moment:?} can be heard");
            assert!(moment == Moment::Move || loudness(&all) > of_move * 1.3, "{moment:?}");
        }
    }

    #[test]
    fn a_sound_is_the_same_each_time_and_unlike_the_others() {
        for (i, moment) in ALL.into_iter().enumerate() {
            assert_eq!(samples(moment), samples(moment));
            assert_eq!(ready(moment)[..], samples(moment));
            assert!(ALL.into_iter().skip(i + 1).all(|other| samples(other) != samples(moment)), "{moment:?}");
        }
    }
}
