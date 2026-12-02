//! Values that animate: one scalar spring, one tween, and the two properties
//! the scene is allowed to move.
//!
//! Everything here is a pure function of `(state, target, dt)`. The stage owns
//! the state machine that flips targets and calls `snap` on a seek; keeping
//! that out of this module is what makes the trajectories testable without a
//! window.

use std::time::Duration;

use serde::{Deserialize, Serialize};

/// Integration step. A fixed step keeps a spring's trajectory independent of
/// the display rate, which the tests pin down.
const SUBSTEP: Duration = Duration::from_nanos(4_166_667);

/// One long frame must not turn into a burst of catch-up work. Half a second
/// of stall is already a missed beat, not a frame.
const MAX_FRAME: Duration = Duration::from_millis(50);

const MAX_SUBSTEPS: u32 = 16;

/// How close counts as settled, and for how many frames.
const SETTLE_EPSILON: f32 = 1e-3;
const SETTLE_FRAMES: u8 = 3;

/// The only two properties a scene animates.
///
/// Font size is deliberately absent: it is part of the text cache key, so
/// changing it re-shapes the paragraph. Fades and offsets do not.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Property {
    pub dy: f32,
    pub opacity: f32,
}

impl Property {
    /// Resting state: no offset, fully visible.
    pub const REST: Self = Self {
        dy: 0.0,
        opacity: 1.0,
    };

    pub const fn new(dy: f32, opacity: f32) -> Self {
        Self { dy, opacity }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        Self {
            dy: self.dy + (other.dy - self.dy) * t,
            opacity: self.opacity + (other.opacity - self.opacity) * t,
        }
    }

    fn distance(self, other: Self) -> f32 {
        (self.dy - other.dy)
            .abs()
            .max((self.opacity - other.opacity).abs())
    }

    fn speed(self) -> f32 {
        self.dy.abs().max(self.opacity.abs())
    }
}

impl Default for Property {
    fn default() -> Self {
        Self::REST
    }
}

/// A spring described in the terms a scene file uses.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spring {
    pub stiffness: f32,
    pub damping: f32,
    pub mass: f32,
}

impl Spring {
    pub fn new(stiffness: f32, damping: f32, mass: f32) -> Self {
        Self {
            stiffness: finite(stiffness, 180.0, 0.1, 2_000.0),
            damping: finite(damping, 18.0, 0.0, 400.0),
            mass: finite(mass, 1.0, 0.05, 20.0),
        }
    }

    /// Advances by `dt`, integrating in fixed substeps.
    ///
    /// The remainder stays in the state, so two different frame rates that
    /// cover the same simulated time take the same number of substeps.
    pub fn step(&self, state: &mut SpringState, target: Property, dt: Duration) {
        if dt.is_zero() {
            return;
        }

        state.accumulator += dt.min(MAX_FRAME);

        let h = SUBSTEP.as_secs_f32();
        for _ in 0..MAX_SUBSTEPS {
            if state.accumulator < SUBSTEP {
                break;
            }

            let offset = state.value.dy - target.dy;
            let acceleration =
                (-self.stiffness * offset - self.damping * state.velocity.dy) / self.mass;
            state.velocity.dy += acceleration * h;
            state.value.dy += state.velocity.dy * h;

            let offset = state.value.opacity - target.opacity;
            let acceleration =
                (-self.stiffness * offset - self.damping * state.velocity.opacity) / self.mass;
            state.velocity.opacity += acceleration * h;
            state.value.opacity += state.velocity.opacity * h;

            state.accumulator = state.accumulator.saturating_sub(SUBSTEP);
        }

        if state.value.distance(target) < SETTLE_EPSILON && state.velocity.speed() < SETTLE_EPSILON
        {
            state.settled_frames = state.settled_frames.saturating_add(1);
        } else {
            state.settled_frames = 0;
        }

        if state.settled_frames >= SETTLE_FRAMES {
            self.snap(state, target);
        }
    }

    /// Lands on the target immediately, with no velocity. A seek uses this so
    /// the scene does not spend a second travelling from the old line.
    pub fn snap(&self, state: &mut SpringState, target: Property) {
        state.snap_to(target);
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SpringState {
    pub value: Property,
    pub velocity: Property,
    accumulator: Duration,
    settled_frames: u8,
}

impl SpringState {
    pub fn new(value: Property) -> Self {
        Self {
            value,
            velocity: Property::new(0.0, 0.0),
            accumulator: Duration::ZERO,
            settled_frames: 0,
        }
    }

    /// True once the spring has been within the epsilon for three frames, or
    /// after a snap.
    pub fn is_settled(&self) -> bool {
        self.settled_frames >= SETTLE_FRAMES
    }

    /// Jumps to `value` and marks the spring settled, without needing a
    /// configuration. Used when a seek clears an animation.
    pub fn snap_to(&mut self, value: Property) {
        self.value = value;
        self.velocity = Property::new(0.0, 0.0);
        self.accumulator = Duration::ZERO;
        self.settled_frames = SETTLE_FRAMES;
    }
}

impl Default for SpringState {
    fn default() -> Self {
        Self::new(Property::REST)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Ease {
    Linear,
    #[default]
    OutCubic,
    InOutCubic,
}

impl Ease {
    pub fn apply(self, t: f32) -> f32 {
        let t = t.clamp(0.0, 1.0);
        match self {
            Self::Linear => t,
            Self::OutCubic => 1.0 - (1.0 - t).powi(3),
            Self::InOutCubic => {
                if t < 0.5 {
                    4.0 * t * t * t
                } else {
                    1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
                }
            }
        }
    }
}

/// A fixed-duration move, for exits where a spring's tail would linger.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tween {
    pub duration: Duration,
    pub ease: Ease,
}

impl Tween {
    pub const fn new(duration: Duration, ease: Ease) -> Self {
        Self { duration, ease }
    }

    pub fn start(&self, state: &mut TweenState, from: Property, to: Property) {
        state.from = from;
        state.to = to;
        state.value = from;
        state.elapsed = Duration::ZERO;
        state.running = true;
    }

    pub fn step(&self, state: &mut TweenState, dt: Duration) {
        if !state.running || dt.is_zero() {
            return;
        }

        if self.duration.is_zero() {
            self.snap(state, state.to);
            return;
        }

        state.elapsed += dt;
        let t = (state.elapsed.as_secs_f32() / self.duration.as_secs_f32()).min(1.0);
        state.value = state.from.lerp(state.to, self.ease.apply(t));

        if t >= 1.0 {
            self.snap(state, state.to);
        }
    }

    pub fn snap(&self, state: &mut TweenState, to: Property) {
        state.to = to;
        state.value = to;
        state.elapsed = self.duration;
        state.running = false;
    }
}

#[derive(Debug, Clone, Copy)]
pub struct TweenState {
    pub value: Property,
    pub running: bool,
    from: Property,
    to: Property,
    elapsed: Duration,
}

impl TweenState {
    pub fn new(value: Property) -> Self {
        Self {
            value,
            running: false,
            from: value,
            to: value,
            elapsed: Duration::ZERO,
        }
    }
}

impl Default for TweenState {
    fn default() -> Self {
        Self::new(Property::REST)
    }
}

fn finite(value: f32, fallback: f32, min: f32, max: f32) -> f32 {
    if value.is_finite() {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FRAME: Duration = Duration::from_millis(16);

    fn target() -> Property {
        Property::new(100.0, 0.2)
    }

    fn run(spring: &Spring, state: &mut SpringState, target: Property, frames: u32) {
        for _ in 0..frames {
            spring.step(state, target, FRAME);
        }
    }

    #[test]
    fn a_spring_settles_at_the_target() {
        let spring = Spring::new(180.0, 18.0, 1.0);
        let mut state = SpringState::new(Property::REST);

        run(&spring, &mut state, target(), 240);

        assert!(state.is_settled());
        assert_eq!(state.value, target());
        assert_eq!(state.velocity, Property::new(0.0, 0.0));
    }

    #[test]
    fn more_damping_overshoots_less() {
        let mut loose = SpringState::new(Property::REST);
        let mut tight = SpringState::new(Property::REST);

        let mut loose_peak: f32 = 0.0;
        let mut tight_peak: f32 = 0.0;
        for _ in 0..60 {
            Spring::new(200.0, 4.0, 1.0).step(&mut loose, target(), FRAME);
            Spring::new(200.0, 40.0, 1.0).step(&mut tight, target(), FRAME);
            loose_peak = loose_peak.max(loose.value.dy);
            tight_peak = tight_peak.max(tight.value.dy);
        }

        assert!(
            loose_peak > tight_peak,
            "loose {loose_peak} tight {tight_peak}"
        );
        assert!(tight_peak <= 101.0, "tight peak {tight_peak}");
    }

    #[test]
    fn frame_rate_does_not_change_the_trajectory() {
        let spring = Spring::new(180.0, 18.0, 1.0);
        let substeps = 60;

        let mut coarse = SpringState::new(Property::REST);
        for _ in 0..substeps / 4 {
            spring.step(&mut coarse, target(), SUBSTEP * 4);
        }

        let mut fine = SpringState::new(Property::REST);
        for _ in 0..substeps {
            spring.step(&mut fine, target(), SUBSTEP);
        }

        assert!((coarse.value.dy - fine.value.dy).abs() < 1e-4);
        assert!((coarse.value.opacity - fine.value.opacity).abs() < 1e-4);
        assert!((coarse.velocity.dy - fine.velocity.dy).abs() < 1e-4);
    }

    #[test]
    fn a_long_stall_is_clamped_to_one_max_frame() {
        let spring = Spring::new(180.0, 18.0, 1.0);
        let mut once = SpringState::new(Property::REST);
        let mut stalled = SpringState::new(Property::REST);

        spring.step(&mut once, target(), MAX_FRAME);
        spring.step(&mut stalled, target(), Duration::from_secs(1));

        assert_eq!(once.value.dy, stalled.value.dy);
        assert_eq!(once.velocity.dy, stalled.velocity.dy);
    }

    #[test]
    fn snapping_lands_without_travelling() {
        let spring = Spring::new(180.0, 18.0, 1.0);
        let mut state = SpringState::new(Property::REST);

        spring.snap(&mut state, target());

        assert_eq!(state.value, target());
        assert!(state.is_settled());
    }

    #[test]
    fn settling_needs_three_quiet_frames() {
        let spring = Spring::new(200.0, 30.0, 1.0);
        let mut state = SpringState::new(target());
        spring.step(&mut state, target(), FRAME);
        assert!(!state.is_settled());

        spring.step(&mut state, target(), FRAME);
        assert!(!state.is_settled());

        spring.step(&mut state, target(), FRAME);
        assert!(state.is_settled());
    }

    #[test]
    fn a_zero_step_does_not_move_anything() {
        let spring = Spring::new(180.0, 18.0, 1.0);
        let mut state = SpringState::new(Property::REST);
        let before = state.value;

        spring.step(&mut state, target(), Duration::ZERO);

        assert_eq!(state.value, before);
        assert!(!state.is_settled());
    }

    #[test]
    fn invalid_configuration_falls_back_to_finite_values() {
        let spring = Spring::new(f32::NAN, f32::INFINITY, -1.0);

        assert!(spring.stiffness.is_finite() && spring.stiffness > 0.0);
        assert!(spring.damping.is_finite() && spring.damping >= 0.0);
        assert!(spring.mass.is_finite() && spring.mass > 0.0);

        let mut state = SpringState::new(Property::REST);
        spring.step(&mut state, target(), FRAME);
        assert!(state.value.dy.is_finite());
        assert!(state.value.opacity.is_finite());
    }

    #[test]
    fn a_tween_hits_both_endpoints() {
        let tween = Tween::new(Duration::from_millis(200), Ease::OutCubic);
        let mut state = TweenState::new(Property::REST);

        tween.start(&mut state, Property::REST, target());
        assert_eq!(state.value, Property::REST);

        tween.step(&mut state, Duration::from_millis(100));
        let halfway = state.value.dy;
        assert!(halfway > 0.0 && halfway < 100.0, "{halfway}");
        assert!(state.running);

        tween.step(&mut state, Duration::from_millis(200));
        assert_eq!(state.value, target());
        assert!(!state.running);
    }

    #[test]
    fn easing_is_bounded_and_hits_the_ends() {
        for ease in [Ease::Linear, Ease::OutCubic, Ease::InOutCubic] {
            assert_eq!(ease.apply(0.0), 0.0);
            assert_eq!(ease.apply(1.0), 1.0);
            for step in 0..=100 {
                let value = ease.apply(step as f32 / 100.0);
                assert!((0.0..=1.0).contains(&value), "{value}");
            }
        }
    }

    #[test]
    fn a_tween_snaps_on_a_seek() {
        let tween = Tween::new(Duration::from_millis(200), Ease::Linear);
        let mut state = TweenState::new(Property::REST);
        tween.start(&mut state, Property::REST, target());
        tween.step(&mut state, Duration::from_millis(50));

        tween.snap(&mut state, Property::new(30.0, 0.5));

        assert_eq!(state.value, Property::new(30.0, 0.5));
        assert!(!state.running);
    }
}
