//! Turns a controller into steps, with repeats while a direction is held.

use crate::grid::Step;
use gilrs::{Axis, Button, EventType, Gilrs};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Move(Step),
    Choose,
    Add,
    Options,
    Back,
    Menu,
}

const FIRST: Duration = Duration::from_millis(340);
const THEN: Duration = Duration::from_millis(105);
/// After this many repeats the user is travelling, not aiming.
const HURRY_AFTER: u32 = 6;
const HURRY: Duration = Duration::from_millis(60);
/// The stick counts as pushed above the first and as let go below the second, so it cannot flutter.
const PUSHED: f32 = 0.6;
const LET_GO: f32 = 0.4;

/// A held direction and when it next repeats.
#[derive(Debug, Default)]
struct Held {
    step: Option<Step>,
    next: Option<Instant>,
    count: u32,
}

impl Held {
    /// Returns the step to take right away, if the direction is new.
    fn set(&mut self, step: Option<Step>, now: Instant) -> Option<Step> {
        if step == self.step {
            return None;
        }
        *self = Self { step, next: step.map(|_| now + FIRST), count: 0 };
        step
    }

    fn repeat(&mut self, now: Instant) -> Option<Step> {
        if self.next.is_none_or(|at| now < at) {
            return None;
        }
        self.count += 1;
        self.next = Some(now + if self.count > HURRY_AFTER { HURRY } else { THEN });
        self.step
    }
}

fn stick(x: f32, y: f32, held: Option<Step>) -> Option<Step> {
    let limit = if held.is_some() { LET_GO } else { PUSHED };
    if x.abs().max(y.abs()) < limit {
        return None;
    }
    Some(match (x.abs() > y.abs(), x > 0.0, y > 0.0) {
        (true, true, _) => Step::Right,
        (true, false, _) => Step::Left,
        (false, _, true) => Step::Up,
        (false, _, false) => Step::Down,
    })
}

/// Whether this window is the one that the controller is meant for.
///
/// Not every system tells which window is active. Until this one was told to be in front, nobody knows, and then it
/// listens: a controller that does nothing is worse than one that does too much.
#[derive(Debug, Default)]
pub struct Front {
    /// How often that changed. Zero while nobody knows, odd while in front, even while behind another window.
    turns: AtomicU32,
}

impl Front {
    /// Only the window's own thread tells.
    pub fn tell(&self, is_in_front: bool) {
        let turns = self.turns();
        let was_in_front = turns % 2 == 1;
        if is_in_front != was_in_front {
            self.turns.store(turns.wrapping_add(1), Ordering::Relaxed);
        }
    }

    pub fn listens(&self) -> bool {
        listens(self.turns())
    }

    fn turns(&self) -> u32 {
        self.turns.load(Ordering::Relaxed)
    }
}

fn listens(turns: u32) -> bool {
    turns == 0 || turns % 2 == 1
}

/// What a controller tells, as far as it matters here.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Input {
    Press(Button),
    Release(Button),
    /// The left stick, along one of its axes.
    Stick(Axis, f32),
    Gone,
}

impl Input {
    fn of(event: EventType) -> Option<Self> {
        Some(match event {
            EventType::ButtonPressed(b, _) => Self::Press(b),
            EventType::ButtonReleased(b, _) => Self::Release(b),
            EventType::AxisChanged(axis @ (Axis::LeftStickX | Axis::LeftStickY), value, _) => Self::Stick(axis, value),
            EventType::Disconnected => Self::Gone,
            _ => return None,
        })
    }
}

fn direction(button: Button) -> Option<Step> {
    Some(match button {
        Button::DPadUp => Step::Up,
        Button::DPadDown => Step::Down,
        Button::DPadLeft => Step::Left,
        Button::DPadRight => Step::Right,
        Button::LeftTrigger => Step::PageUp,
        Button::RightTrigger => Step::PageDown,
        _ => return None,
    })
}

/// What is held right now, and what follows from it.
#[derive(Debug, Default)]
struct Hands {
    pad: Held,
    left: Held,
    x: f32,
    y: f32,
    /// The stick was pushed for another window, and has to be let go before it counts here.
    is_stale: bool,
    /// What [`Front`] said last.
    turns: u32,
}

impl Hands {
    /// What to do now: because of this input, and because something is still held.
    fn feel(&mut self, input: Option<Input>, turns: u32, now: Instant) -> impl Iterator<Item = Action> + use<> {
        self.turn(turns);
        let action = input.and_then(|input| self.take(input, now));
        let repeat = self.pad.repeat(now).or_else(|| self.left.repeat(now)).map(Action::Move);
        [action, repeat].into_iter().flatten()
    }

    /// Lets everything go if the window went behind another one, also if it is back already.
    fn turn(&mut self, turns: u32) {
        if turns != self.turns && turns > 1 {
            (self.pad, self.left) = (Held::default(), Held::default());
            self.is_stale = self.is_pushed();
        }
        self.turns = turns;
    }

    fn is_pushed(&self) -> bool {
        self.x.abs().max(self.y.abs()) >= LET_GO
    }

    fn take(&mut self, input: Input, now: Instant) -> Option<Action> {
        let listens = listens(self.turns);
        match input {
            Input::Press(_) if !listens => None,
            Input::Press(Button::South) => Some(Action::Choose),
            Input::Press(Button::West) => Some(Action::Add),
            Input::Press(Button::North) => Some(Action::Options),
            Input::Press(Button::East) => Some(Action::Back),
            Input::Press(Button::Start) => Some(Action::Menu),
            Input::Press(b) => direction(b).and_then(|s| self.pad.set(Some(s), now)).map(Action::Move),
            Input::Release(b) => {
                if direction(b).is_some() && direction(b) == self.pad.step {
                    self.pad.set(None, now);
                }
                None
            }
            Input::Stick(axis, value) => {
                *(if axis == Axis::LeftStickX { &mut self.x } else { &mut self.y }) = value;
                self.is_stale = self.is_pushed() && (self.is_stale || !listens);
                if self.is_stale || !listens {
                    return None;
                }
                self.left.set(stick(self.x, self.y, self.left.step), now).map(Action::Move)
            }
            Input::Gone => {
                *self = Self { turns: self.turns, ..Self::default() };
                None
            }
        }
    }
}

/// Reads controllers until `send` says the window is gone.
pub fn run(front: &Front, send: impl Fn(Action) -> bool) {
    let mut gilrs = match Gilrs::new() {
        Ok(gilrs) => gilrs,
        Err(e) => {
            eprintln!("machinecove: controllers are not available: {e}");
            return;
        }
    };
    let mut hands = Hands::default();
    loop {
        let event = gilrs.next_event_blocking(Some(Duration::from_millis(12)));
        let input = event.and_then(|e| Input::of(e.event));
        if hands.feel(input, front.turns(), Instant::now()).any(|a| !send(a)) {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tap_moves_once_and_a_hold_repeats_and_speeds_up() {
        let start = Instant::now();
        let mut held = Held::default();
        assert_eq!(held.set(Some(Step::Down), start), Some(Step::Down));
        let mut moves = vec![];
        for ms in 0..1500 {
            if held.repeat(start + Duration::from_millis(ms)).is_some() {
                moves.push(ms);
            }
        }
        assert_eq!(moves.first(), Some(&340));
        assert_eq!(moves[1] - moves[0], 105);
        assert_eq!(moves[9] - moves[8], 60);
        held.set(None, start);
        assert_eq!(held.repeat(start + Duration::from_secs(9)), None);
    }

    #[test]
    fn a_stick_resting_near_the_edge_does_not_flutter() {
        assert_eq!(stick(0.0, 0.5, None), None);
        assert_eq!(stick(0.0, 0.7, None), Some(Step::Up));
        assert_eq!(stick(0.0, 0.5, Some(Step::Up)), Some(Step::Up));
        assert_eq!(stick(0.1, 0.3, Some(Step::Up)), None);
        assert_eq!(stick(-0.8, 0.3, None), Some(Step::Left));
    }

    /// A controller, a window and a clock.
    #[derive(Default)]
    struct Couch {
        front: Front,
        hands: Hands,
        passed: Duration,
    }

    impl Couch {
        fn in_front() -> Self {
            let couch = Self::default();
            couch.front.tell(true);
            couch
        }

        fn feel(&mut self, input: Option<Input>) -> Vec<Action> {
            static START: std::sync::LazyLock<Instant> = std::sync::LazyLock::new(Instant::now);
            self.passed += Duration::from_millis(1);
            self.hands.feel(input, self.front.turns(), *START + self.passed).collect()
        }

        fn press(&mut self, button: Button) -> Vec<Action> {
            self.feel(Some(Input::Press(button)))
        }

        fn release(&mut self, button: Button) -> Vec<Action> {
            self.feel(Some(Input::Release(button)))
        }

        fn stick(&mut self, x: f32) -> Vec<Action> {
            self.feel(Some(Input::Stick(Axis::LeftStickX, x)))
        }

        /// What happens in a second in which nothing new is done.
        fn wait(&mut self) -> usize {
            (0..1000).map(|_| self.feel(None).len()).sum()
        }
    }

    const RIGHT: [Action; 1] = [Action::Move(Step::Right)];
    const BUTTONS: [Button; 11] = [
        Button::South,
        Button::West,
        Button::North,
        Button::East,
        Button::Start,
        Button::DPadUp,
        Button::DPadDown,
        Button::DPadLeft,
        Button::DPadRight,
        Button::LeftTrigger,
        Button::RightTrigger,
    ];

    #[test]
    fn every_button_counts_in_front_and_none_behind() {
        let mut couch = Couch::in_front();
        for _ in 0..3 {
            for button in BUTTONS {
                assert_eq!(couch.press(button).len(), 1, "{button:?}");
                couch.release(button);
            }
            assert_eq!(couch.stick(1.0), RIGHT);
            couch.stick(0.0);
            couch.front.tell(false);
            for button in BUTTONS {
                assert_eq!(couch.press(button), [], "{button:?}");
                assert_eq!(couch.wait(), 0, "{button:?} is held");
                couch.release(button);
            }
            assert_eq!(couch.stick(1.0), []);
            assert_eq!(couch.wait(), 0);
            couch.stick(0.0);
            couch.front.tell(true);
        }
    }

    #[test]
    fn the_controller_works_while_nobody_knows_which_window_is_in_front() {
        let mut couch = Couch::default();
        // Some systems say that a new window is not active, and then nothing more.
        for _ in 0..2 {
            assert!(couch.front.listens());
            assert_eq!(couch.press(Button::South), [Action::Choose]);
            couch.front.tell(false);
        }
    }

    #[test]
    fn a_direction_held_from_the_start_goes_on_when_the_window_is_told_to_be_in_front() {
        let mut couch = Couch::default();
        assert_eq!(couch.press(Button::DPadRight), RIGHT);
        couch.front.tell(true);
        assert!(couch.wait() > 3);
    }

    #[test]
    fn a_held_direction_stops_behind_and_does_not_carry_on_in_front() {
        for begin in [Input::Press(Button::DPadRight), Input::Stick(Axis::LeftStickX, 1.0)] {
            let mut couch = Couch::in_front();
            assert_eq!(couch.feel(Some(begin)), RIGHT);
            assert!(couch.wait() > 3);
            couch.front.tell(false);
            assert_eq!(couch.wait(), 0, "{begin:?}, behind");
            couch.front.tell(true);
            assert_eq!(couch.wait(), 0, "{begin:?}, in front again");
        }
    }

    #[test]
    fn a_trip_behind_that_is_over_at_once_ends_a_held_direction_too() {
        let mut couch = Couch::in_front();
        couch.press(Button::DPadRight);
        couch.front.tell(false);
        couch.front.tell(true);
        assert_eq!(couch.wait(), 0);
    }

    #[test]
    fn what_was_pressed_behind_does_nothing_in_front() {
        let mut couch = Couch::in_front();
        couch.front.tell(false);
        for button in BUTTONS {
            couch.press(button);
        }
        couch.front.tell(true);
        assert_eq!(couch.wait(), 0);
        for button in BUTTONS {
            assert_eq!(couch.release(button), []);
        }
        for button in BUTTONS {
            assert_eq!(couch.press(button).len(), 1, "{button:?} is pressed anew");
            couch.release(button);
        }
    }

    #[test]
    fn a_stick_pushed_behind_has_to_be_let_go_first() {
        let mut couch = Couch::in_front();
        couch.front.tell(false);
        couch.stick(0.9);
        couch.front.tell(true);
        for trembling in [0.92, 0.5, 0.9, 1.0] {
            assert_eq!(couch.stick(trembling), []);
        }
        assert_eq!(couch.wait(), 0);
        couch.stick(0.1);
        assert_eq!(couch.stick(0.9), RIGHT);
        assert!(couch.wait() > 3);
    }

    #[test]
    fn a_stick_let_go_behind_works_at_once_in_front() {
        let mut couch = Couch::in_front();
        couch.stick(1.0);
        couch.front.tell(false);
        couch.wait();
        couch.stick(0.0);
        couch.front.tell(true);
        // Without stops in between, as it may be read.
        assert_eq!(couch.stick(1.0), RIGHT);
    }

    #[test]
    fn a_controller_that_goes_away_with_its_stick_pushed_leaves_nothing_behind() {
        let mut couch = Couch::in_front();
        couch.front.tell(false);
        couch.stick(1.0);
        couch.feel(Some(Input::Gone));
        couch.front.tell(true);
        assert_eq!(couch.stick(1.0), RIGHT);
    }
}
