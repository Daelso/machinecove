//! Turns a controller into steps, with repeats while a direction is held.

use crate::grid::Step;
use gilrs::{Axis, Button, EventType, Gilrs};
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
}

impl Hands {
    /// What to do now: because of this input, and because something is still held.
    fn feel(&mut self, input: Option<Input>, now: Instant) -> impl Iterator<Item = Action> + use<> {
        let action = input.and_then(|input| self.take(input, now));
        let repeat = self.pad.repeat(now).or_else(|| self.left.repeat(now)).map(Action::Move);
        [action, repeat].into_iter().flatten()
    }

    fn take(&mut self, input: Input, now: Instant) -> Option<Action> {
        match input {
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
                self.left.set(stick(self.x, self.y, self.left.step), now).map(Action::Move)
            }
            Input::Gone => {
                *self = Self::default();
                None
            }
        }
    }
}

/// Reads controllers until `send` says the window is gone.
pub fn run(send: impl Fn(Action) -> bool) {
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
        if hands.feel(input, Instant::now()).any(|a| !send(a)) {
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
}
