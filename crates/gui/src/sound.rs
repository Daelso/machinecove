//! Short, quiet sounds for what the user does, and for how work ended. Nothing here ever waits for a sound, and
//! without a sound server there is just silence.

mod mixer;
mod notes;
mod player;

use mixer::Pace;
use player::Player;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError, sync_channel};
use std::time::{Duration, Instant};

/// More than this never waits for the player. What does not fit is not heard.
const QUEUE: usize = 4;

/// How long the end of the program waits for the output to be let go.
const PARTING: Duration = Duration::from_millis(150);

/// What is worth a sound.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Moment {
    Move,
    Choose,
    Back,
    On,
    Off,
    Done,
    Failed,
}

impl Moment {
    /// How late it may still be heard. A sound that comes long after a press belongs to nothing.
    fn patience(self) -> Duration {
        match self {
            Self::Move | Self::Choose | Self::Back | Self::On | Self::Off => Duration::from_millis(150),
            Self::Done | Self::Failed => Duration::from_secs(1),
        }
    }
}

/// A sound that should be heard.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cue {
    pub moment: Moment,
    strength: f32,
    /// After this it is too late.
    until: Instant,
}

/// Set as long as sound is wanted from the player that has it.
pub type Wanted = Arc<AtomicBool>;

/// Gets a player going, which ends when nobody sends cues any more.
type Start = Box<dyn Fn(Receiver<Cue>, Wanted)>;

/// The window's side of it.
pub struct Sounds {
    start: Start,
    player: Option<(SyncSender<Cue>, Wanted)>,
    /// The last player that had to stop. It may still be at it.
    stopped: Option<Wanted>,
    is_on: bool,
    is_in_front: bool,
    pace: Pace,
}

impl Sounds {
    /// Nothing is heard before the window is in front.
    pub fn new(is_on: bool) -> Self {
        let player = Arc::new(Player::default());
        Self::with(is_on, move |cues, wanted| {
            let player = player.clone();
            // Without a thread there is no sound, and nothing else is missing.
            let _ = std::thread::Builder::new().name("sounds".into()).spawn(move || player.run(&cues, &wanted));
        })
    }

    /// For pictures and measurements.
    pub fn none() -> Self {
        Self::with(false, |_, _| {})
    }

    fn with(is_on: bool, start: impl Fn(Receiver<Cue>, Wanted) + 'static) -> Self {
        Self { start: Box::new(start), player: None, stopped: None, is_on, is_in_front: false, pace: Pace::default() }
    }

    pub fn play(&mut self, moment: Moment) {
        let now = Instant::now();
        if !self.is_on || !self.is_in_front {
            return;
        }
        let strength = if moment == Moment::Move { self.pace.strength(now) } else { Some(1.0) };
        let Some(strength) = strength else { return };
        let cue = Cue { moment, strength, until: now + moment.patience() };
        let player = self.player.take().unwrap_or_else(|| self.begin());
        // One that is gone is replaced with the next sound. A full queue means that it is busy or stuck.
        if !matches!(player.0.try_send(cue), Err(TrySendError::Disconnected(_))) {
            self.player = Some(player);
        }
    }

    fn begin(&self) -> (SyncSender<Cue>, Wanted) {
        let (send, receive) = sync_channel(QUEUE);
        let wanted = Arc::new(AtomicBool::new(true));
        (self.start)(receive, wanted.clone());
        (send, wanted)
    }

    /// The user's switch.
    pub fn turn(&mut self, is_on: bool) {
        self.is_on = is_on;
        self.hush_unless_wanted();
    }

    /// Whether the window is the one in front.
    pub fn front(&mut self, is_in_front: bool) {
        self.is_in_front = is_in_front;
        self.hush_unless_wanted();
    }

    /// Lets the player go, which cannot get lost: a full queue does not matter for it.
    fn hush_unless_wanted(&mut self) {
        if !self.is_on || !self.is_in_front {
            self.hush();
        }
    }

    fn hush(&mut self) {
        if let Some((_, wanted)) = self.player.take() {
            wanted.store(false, Ordering::Relaxed);
            self.stopped = Some(wanted);
        }
    }

    /// Before the program ends: lets the last sound fade and the output go, which only takes a moment.
    pub fn finish(&mut self) {
        self.hush();
        let (Some(wanted), end) = (self.stopped.take(), Instant::now() + PARTING) else { return };
        // The player and the library's thread both hold it until they are through.
        while Arc::strong_count(&wanted) > 1 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

impl Drop for Sounds {
    fn drop(&mut self) {
        self.hush();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;

    type Players = Vec<(Receiver<Cue>, Wanted)>;

    /// Takes the place of all players and notes what they should play.
    #[derive(Clone, Default)]
    pub struct Ear(Rc<RefCell<Players>>);

    impl Ear {
        /// Sounds that are on and in front.
        pub fn sounds(&self) -> Sounds {
            let players = self.0.clone();
            let mut sounds = Sounds::with(true, move |cues, wanted| players.borrow_mut().push((cues, wanted)));
            sounds.front(true);
            sounds
        }

        fn cues(&self) -> Vec<Cue> {
            self.0.borrow().iter().flat_map(|(cues, _)| cues.try_iter()).collect()
        }

        /// What was asked for since the last time.
        pub fn heard(&self) -> Vec<Moment> {
            self.cues().into_iter().map(|cue| cue.moment).collect()
        }

        /// Whether any player may have the output now.
        pub fn is_wanted(&self) -> bool {
            self.wanted().contains(&true)
        }

        fn wanted(&self) -> Vec<bool> {
            self.0.borrow().iter().map(|(_, wanted)| wanted.load(Ordering::Relaxed)).collect()
        }
    }

    #[test]
    fn a_sound_says_what_it_is_and_when_it_is_too_late() {
        let ear = Ear::default();
        let mut sounds = ear.sounds();
        assert!(ear.0.borrow().is_empty(), "nothing is opened before the first sound");
        for (moment, patience) in [(Moment::Choose, 150), (Moment::Done, 1000), (Moment::Move, 150)] {
            let before = Instant::now();
            sounds.play(moment);
            let cues = ear.cues();
            assert_eq!((cues.len(), cues[0].moment, cues[0].strength), (1, moment, 1.0));
            let left = cues[0].until - before;
            assert!(left >= Duration::from_millis(patience) && left < Duration::from_millis(patience + 100));
        }
        assert_eq!(ear.wanted(), [true], "one player does it all");
    }

    #[test]
    fn steps_that_follow_too_fast_have_no_sound_of_their_own() {
        let ear = Ear::default();
        let mut sounds = ear.sounds();
        for moment in [Moment::Move, Moment::Move, Moment::Choose, Moment::Move] {
            sounds.play(moment);
        }
        assert_eq!(ear.heard(), [Moment::Move, Moment::Choose]);
    }

    #[test]
    fn nothing_is_heard_when_off_or_behind_something_else() {
        let ear = Ear::default();
        let mut sounds = ear.sounds();
        sounds.play(Moment::Choose);
        sounds.turn(false);
        assert_eq!(ear.wanted(), [false]);
        sounds.play(Moment::Done);
        sounds.turn(true);
        sounds.front(false);
        sounds.play(Moment::Done);
        sounds.turn(false);
        sounds.front(true);
        sounds.play(Moment::Done);
        assert_eq!((ear.heard(), ear.wanted()), (vec![Moment::Choose], vec![false]));
        sounds.turn(true);
        sounds.play(Moment::On);
        assert_eq!((ear.heard(), ear.wanted()), (vec![Moment::On], vec![false, true]), "a new player");
        drop(sounds);
        assert_eq!(ear.wanted(), [false, false], "closing lets go too");
    }

    #[test]
    fn a_player_that_hangs_holds_nothing_up_and_still_hears_that_it_should_stop() {
        let ear = Ear::default();
        let mut sounds = ear.sounds();
        let start = Instant::now();
        for _ in 0..1000 {
            sounds.play(Moment::Choose);
        }
        sounds.turn(false);
        assert!(start.elapsed() < Duration::from_secs(1));
        assert_eq!(ear.wanted(), [false]);
        assert_eq!(ear.heard().len(), QUEUE);
        let all = ear.0.borrow();
        assert!(all[0].0.recv().is_err(), "it ends as soon as the queue is empty");
    }

    #[test]
    fn a_player_that_is_gone_is_replaced() {
        let ear = Ear::default();
        let mut sounds = ear.sounds();
        sounds.play(Moment::Choose);
        ear.0.borrow_mut().clear();
        sounds.play(Moment::Choose);
        sounds.play(Moment::Back);
        assert_eq!(ear.heard(), [Moment::Back]);
    }

    #[test]
    fn the_end_waits_until_the_output_is_let_go_but_not_for_ever() {
        let slow = |ms| {
            let mut sounds = Sounds::with(true, move |cues, wanted| {
                std::thread::spawn(move || {
                    while cues.recv().is_ok() {}
                    std::thread::sleep(Duration::from_millis(ms));
                    drop(wanted);
                });
            });
            sounds.front(true);
            sounds.play(Moment::Choose);
            sounds.front(false);
            let start = Instant::now();
            sounds.finish();
            start.elapsed()
        };
        assert!(slow(60) >= Duration::from_millis(60));
        let most = slow(3000);
        assert!(most >= PARTING && most < Duration::from_secs(1), "{most:?}");
        let start = Instant::now();
        Sounds::none().finish();
        assert!(start.elapsed() < Duration::from_millis(20), "there is nothing to wait for");
    }

    #[test]
    fn without_sound_nothing_is_ever_opened() {
        let mut sounds = Sounds::none();
        sounds.front(true);
        sounds.play(Moment::Choose);
        assert!(sounds.player.is_none());
    }
}
