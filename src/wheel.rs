//! How far a turn of the mouse wheel moves the pages: the slower, the
//! closer to a line at a time, and the faster, the further each step goes.
//!
//! What turns differs. A wheel with notches sends one whole step for each. A
//! wheel without, or one that is finely divided, sends equal parts of a step
//! in quick succession, and may go on turning by itself. A touchpad sends
//! amounts of any size: its system has made them faster for a quick finger
//! already, and lets them run out, so that they are passed on as they are.
//! Which one it is shows in the amounts alone: Windows does not tell.

use egui::{Event, MouseWheelUnit, TouchPhase, Vec2};

/// What a whole step is made of, as Windows and Linux count.
const STEP: f32 = 120.0;
/// Logical pixels in a step, as egui has it (`line_scroll_speed`).
const STEP_POINTS: f32 = 40.0;
/// How long a step counts for how fast the wheel turns, in seconds.
const MEMORY: f32 = 0.15;
/// Without a turn for this long, the next one is a new one, maybe of
/// something else.
const REST: f64 = 0.4;
/// Steps that count at the moment up to which nothing is added: some 7 in a
/// second, as when one reads on line by line.
const SLOW: f32 = 1.5;
/// The most a step can count for is what makes the steps that count at the
/// moment come to this many: a wheel that spins freely does not run away.
const TOP: f32 = 43.0;
/// The parts finely divided wheels send: an eighth of a step and others.
const PARTS: [u16; 4] = [8, 10, 12, 15];

/// The state of the wheel between two of its events.
#[derive(Debug, Default)]
pub struct Wheel {
    /// How many steps count at the moment: fewer with time.
    level: f32,
    up: bool,
    last: Option<f64>,
    /// Which of [`PARTS`] all amounts of this turn were made of, a bit for
    /// each. With none left it is a touchpad.
    parts: u8,
    /// All of them were whole steps.
    whole: bool,
}

impl Wheel {
    /// Changes how far the turns of the wheel in `events`, which came at
    /// `now`, in seconds, will move the pages.
    pub fn turn(&mut self, now: f64, events: &mut [Event]) {
        for event in events {
            let Event::MouseWheel {
                unit,
                delta,
                phase,
                modifiers,
                ..
            } = event
            else {
                continue;
            };
            // With a key it zooms, or moves the pages sideways. Points are
            // what a touchpad sends where the system tells it from a wheel.
            if *unit != MouseWheelUnit::Line
                || *phase != TouchPhase::Move
                || modifiers.any()
                || delta.x != 0.0
            {
                self.last = None;
                continue;
            }
            if let Some((new_unit, steps)) = self.step(now, delta.y) {
                *unit = new_unit;
                *delta = Vec2::new(0.0, steps);
            }
        }
    }

    /// One event of `steps` steps: what is to become of it, if anything.
    fn step(&mut self, now: f64, steps: f32) -> Option<(MouseWheelUnit, f32)> {
        if steps == 0.0 {
            return None;
        }
        let since = self.last.replace(now).map(|last| (now - last).max(0.0));
        let up = steps > 0.0;
        match since.filter(|s| *s < REST) {
            Some(since) => self.level *= (-since as f32 / MEMORY).exp(),
            None => {
                self.level = 0.0;
                self.parts = !0;
                self.whole = true;
            }
        }
        if std::mem::replace(&mut self.up, up) != up {
            self.level = 0.0;
        }
        let amount = (steps.abs() * STEP).round();
        // One as large as this is no part of a step.
        let amount = amount.min(f32::from(u16::MAX)) as u16;
        for (i, part) in PARTS.iter().enumerate() {
            if !amount.is_multiple_of(*part) {
                self.parts &= !(1 << i);
            }
        }
        self.parts &= (1 << PARTS.len()) - 1;
        self.whole &= amount.is_multiple_of(STEP as u16);
        if self.parts == 0 {
            // A finger is followed at once. Points are, while steps are
            // spread over some frames.
            return Some((MouseWheelUnit::Point, steps * STEP_POINTS));
        }
        self.level += steps.abs();
        Some((MouseWheelUnit::Line, steps * self.gain()))
    }

    /// What a step counts for, as fast as the wheel turns now.
    fn gain(&self) -> f32 {
        let fast = (self.level - SLOW).max(0.0);
        let gain = if self.whole {
            (1.0 + fast.powf(1.4)).min(6.5)
        } else {
            // It is quicker to turn, and does not stop at each notch.
            (1.0 + 0.6 * fast.powf(1.2)).min(4.0)
        };
        gain.min((TOP / self.level.max(1.0)).max(1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Modifiers, MouseWheelSource, vec2};

    fn event(steps: f32, modifiers: Modifiers) -> Event {
        Event::MouseWheel {
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, steps),
            phase: TouchPhase::Move,
            source: MouseWheelSource::Unknown,
            modifiers,
        }
    }

    /// How far each of `n` events goes, in logical pixels, `apart` seconds
    /// one after the other.
    fn turned(wheel: &mut Wheel, from: f64, apart: f64, steps: &[f32]) -> Vec<f32> {
        let points = |(i, steps): (usize, &f32)| {
            let mut events = [event(*steps, Modifiers::NONE)];
            wheel.turn(from + apart * i as f64, &mut events);
            let Event::MouseWheel { unit, delta, .. } = events[0] else {
                unreachable!()
            };
            match unit {
                MouseWheelUnit::Line => delta.y * STEP_POINTS,
                _ => delta.y,
            }
        };
        steps.iter().enumerate().map(points).collect()
    }

    #[test]
    fn a_slow_wheel_goes_step_by_step() {
        for apart in [1.0, 0.3, 0.2] {
            let went = turned(&mut Wheel::default(), 0.0, apart, &[-1.0; 12]);
            assert_eq!(went, [-40.0; 12], "{apart}");
        }
    }

    #[test]
    fn a_fast_wheel_goes_further() {
        // How far a step goes once the wheel turns at this many in a second.
        let speed = |rate: f64| {
            let went = turned(&mut Wheel::default(), 0.0, 1.0 / rate, &[-1.0; 60]);
            assert!(went.iter().all(|w| *w < 0.0));
            // It never goes back while it turns evenly.
            assert!(went.windows(2).all(|w| w[1] <= w[0] + 0.01), "{went:?}");
            -went[59]
        };
        let speeds = [5.0, 10.0, 15.0, 20.0, 30.0, 40.0].map(speed);
        assert!(speeds.windows(2).all(|s| s[1] >= s[0]), "{speeds:?}");
        assert_eq!(speeds[0], 40.0);
        assert!((50.0..70.0).contains(&speeds[1]), "{speeds:?}");
        assert!((120.0..180.0).contains(&speeds[3]), "{speeds:?}");
        assert!(speeds[4] > 200.0, "{speeds:?}");
        // One flick of eight notches: about a page, where it was a third.
        let flick = turned(&mut Wheel::default(), 0.0, 0.03, &[-1.0; 8]);
        let flick = -flick.iter().sum::<f32>();
        assert!((900.0..1500.0).contains(&flick), "{flick}");
    }

    /// A wheel that spins freely gets no faster than it can be followed.
    #[test]
    fn there_is_a_top_speed() {
        for rate in [60.0, 100.0, 300.0] {
            let went = turned(&mut Wheel::default(), 0.0, 1.0 / rate, &[1.0; 600]);
            let a_second = went[599] * rate as f32;
            assert!((5000.0..13000.0).contains(&a_second), "{rate}: {a_second}");
        }
    }

    #[test]
    fn a_pause_or_a_turn_back_starts_anew() {
        let mut wheel = Wheel::default();
        turned(&mut wheel, 0.0, 0.03, &[-1.0; 20]);
        assert_eq!(turned(&mut wheel, 0.63, 0.3, &[1.0; 3]), [40.0; 3]);
        turned(&mut wheel, 5.0, 0.03, &[-1.0; 20]);
        assert_eq!(turned(&mut wheel, 6.1, 0.3, &[-1.0; 3]), [-40.0; 3]);
    }

    /// The same turn in eighths of a step goes about as far while it is
    /// slow, and also further when it is fast.
    #[test]
    fn a_finely_divided_wheel() {
        let slow = turned(&mut Wheel::default(), 0.0, 0.03, &[-0.125; 40]);
        assert_eq!(slow, [-5.0; 40]);
        let fast = turned(&mut Wheel::default(), 0.0, 1.0 / 240.0, &[-0.125; 240]);
        assert!(fast[239] < -15.0 && fast[239] >= -20.0, "{}", fast[239]);
    }

    /// Its own system has made the turns of a touchpad faster already.
    #[test]
    fn a_touchpad_is_passed_on() {
        let amounts = [-1.0, -4.0, -11.0, -29.0, -53.0, -80.0, -77.0, -31.0, -6.0];
        let steps = amounts.map(|a| a / STEP);
        let mut wheel = Wheel::default();
        for round in 0..5 {
            let went = turned(&mut wheel, f64::from(round) * 0.09, 0.01, &steps);
            for (w, a) in went.iter().zip(amounts) {
                assert!((w - a / 3.0).abs() < 0.01, "{went:?}");
            }
        }
    }

    #[test]
    fn a_wheel_that_zooms_is_left_alone() {
        let mut wheel = Wheel::default();
        for modifiers in [Modifiers::COMMAND, Modifiers::CTRL, Modifiers::SHIFT] {
            let mut events = vec![event(-1.0, modifiers); 20];
            let before = events.clone();
            wheel.turn(0.0, &mut events);
            assert_eq!(events, before);
        }
    }
}
