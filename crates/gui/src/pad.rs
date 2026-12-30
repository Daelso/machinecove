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

/// Reads controllers until `send` says the window is gone.
pub fn run(send: impl Fn(Action) -> bool) {
    let mut gilrs = match Gilrs::new() {
        Ok(gilrs) => gilrs,
        Err(e) => {
            eprintln!("machinecove: controllers are not available: {e}");
            return;
        }
    };
    let (mut pad, mut left) = (Held::default(), Held::default());
    let (mut x, mut y) = (0.0, 0.0);
    loop {
        let event = gilrs.next_event_blocking(Some(Duration::from_millis(12)));
        let now = Instant::now();
        let direction = |b| match b {
            Button::DPadUp => Some(Step::Up),
            Button::DPadDown => Some(Step::Down),
            Button::DPadLeft => Some(Step::Left),
            Button::DPadRight => Some(Step::Right),
            Button::LeftTrigger => Some(Step::PageUp),
            Button::RightTrigger => Some(Step::PageDown),
            _ => None,
        };
        let action = match event.map(|e| e.event) {
            Some(EventType::ButtonPressed(b, _)) => match b {
                Button::South => Some(Action::Choose),
                Button::West => Some(Action::Add),
                Button::North => Some(Action::Options),
                Button::East => Some(Action::Back),
                Button::Start => Some(Action::Menu),
                _ => direction(b).and_then(|s| pad.set(Some(s), now)).map(Action::Move),
            },
            Some(EventType::ButtonReleased(b, _)) => {
                if direction(b).is_some() && direction(b) == pad.step {
                    pad.set(None, now);
                }
                None
            }
            Some(EventType::AxisChanged(axis, value, _)) => {
                match axis {
                    Axis::LeftStickX => x = value,
                    Axis::LeftStickY => y = value,
                    _ => {}
                }
                left.set(stick(x, y, left.step), now).map(Action::Move)
            }
            Some(EventType::Disconnected) => {
                (pad, left, x, y) = (Held::default(), Held::default(), 0.0, 0.0);
                None
            }
            _ => None,
        };
        let repeat = pad.repeat(now).or_else(|| left.repeat(now)).map(Action::Move);
        if [action, repeat].into_iter().flatten().any(|a| !send(a)) {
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
