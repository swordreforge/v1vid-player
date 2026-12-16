//! A scene element's entry/exit animation.
//!
//! A motion describes the *away* state: a spring names it in `from`, a tween in
//! `to`. Entering moves from away to rest, exiting moves from the current value
//! to away, so one declaration drives both directions and a mid-flight
//! transition does not jump.

use std::time::Duration;

use crate::stage::scene::Motion;
use crate::stage::spring::{Property, SpringState, Tween, TweenState};

#[derive(Debug, Clone, Copy)]
pub struct Animator {
    motion: Motion,
    value: Property,
    target: Property,
    spring: SpringState,
    tween: TweenState,
}

impl Animator {
    pub fn new(motion: Motion) -> Self {
        let mut spring = SpringState::new(Property::REST);
        spring.snap_to(Property::REST);

        Self {
            value: Property::REST,
            target: Property::REST,
            spring,
            tween: TweenState::new(Property::REST),
            motion,
        }
    }

    /// The state the element occupies before entering and after leaving.
    pub fn away(&self) -> Property {
        match self.motion {
            Motion::Spring { from, .. } => from,
            Motion::Tween { to, .. } => to,
            Motion::None => Property::REST,
        }
    }

    /// Starts at the away state and moves to rest.
    pub fn enter(&mut self) {
        self.target = Property::REST;
        self.value = self.away();
        self.restart();
    }

    /// Leaves from wherever the element is now.
    pub fn exit(&mut self) {
        self.target = self.away();
        self.restart();
    }

    fn restart(&mut self) {
        self.spring = SpringState::new(self.value);
        self.tween = TweenState::new(self.value);

        match self.motion {
            Motion::None => self.value = self.target,
            Motion::Spring { .. } => {}
            Motion::Tween { ms, ease, .. } => {
                let tween = Tween::new(Duration::from_millis(u64::from(ms)), ease);
                tween.start(&mut self.tween, self.value, self.target);
            }
        }
    }

    pub fn step(&mut self, dt: Duration) {
        match self.motion {
            Motion::None => self.value = self.target,
            Motion::Spring { .. } => {
                let Some(spring) = self.motion.spring_config() else {
                    self.value = self.target;
                    return;
                };
                spring.step(&mut self.spring, self.target, dt);
                self.value = self.spring.value;
            }
            Motion::Tween { .. } => {
                let Some(tween) = self.motion.tween_config() else {
                    self.value = self.target;
                    return;
                };
                tween.step(&mut self.tween, dt);
                self.value = self.tween.value;
            }
        }
    }

    pub fn value(&self) -> Property {
        self.value
    }

    pub fn is_animating(&self) -> bool {
        match self.motion {
            Motion::None => false,
            Motion::Spring { .. } => !self.spring.is_settled(),
            Motion::Tween { .. } => self.tween.running,
        }
    }

    /// Drops any running transition and shows the element at rest. A seek does
    /// this so the stage does not replay an entrance that already happened.
    pub fn snap_to_rest(&mut self) {
        self.value = Property::REST;
        self.target = Property::REST;
        self.spring.snap_to(Property::REST);
        self.tween = TweenState::new(Property::REST);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stage::spring::Ease;

    const FRAME: Duration = Duration::from_millis(16);

    fn spring_motion() -> Motion {
        Motion::Spring {
            stiffness: 180.0,
            damping: 18.0,
            mass: 1.0,
            from: Property::new(24.0, 0.0),
        }
    }

    fn run(animator: &mut Animator, frames: u32) {
        for _ in 0..frames {
            animator.step(FRAME);
        }
    }

    #[test]
    fn entering_starts_away_and_ends_at_rest() {
        let mut animator = Animator::new(spring_motion());
        animator.enter();

        assert_eq!(animator.value(), Property::new(24.0, 0.0));
        assert!(animator.is_animating());

        run(&mut animator, 240);
        assert_eq!(animator.value(), Property::REST);
        assert!(!animator.is_animating());
        assert_eq!(
            animator.away(),
            Property::new(24.0, 0.0),
            "the away state is the spring's from"
        );
    }

    #[test]
    fn exiting_heads_to_the_away_state() {
        let mut animator = Animator::new(Motion::Tween {
            ms: 200,
            ease: Ease::Linear,
            to: Property::new(-16.0, 0.0),
        });

        // Finish the entrance first: a tween enter runs from away to rest.
        animator.enter();
        assert!(animator.is_animating());
        run(&mut animator, 20);
        assert_eq!(animator.value(), Property::REST);

        animator.exit();
        assert!(animator.is_animating());
        run(&mut animator, 20);

        assert_eq!(animator.value(), Property::new(-16.0, 0.0));
        assert!(!animator.is_animating());
    }

    #[test]
    fn a_missing_motion_does_not_animate() {
        let mut animator = Animator::new(Motion::None);
        animator.enter();

        assert_eq!(animator.value(), Property::REST);
        assert!(!animator.is_animating());
    }

    #[test]
    fn a_seek_snaps_to_rest() {
        let mut animator = Animator::new(spring_motion());
        animator.enter();
        animator.step(FRAME);

        animator.snap_to_rest();

        assert_eq!(animator.value(), Property::REST);
        assert!(!animator.is_animating());
    }

    #[test]
    fn a_spring_and_a_tween_agree_on_their_away_state() {
        let spring = Animator::new(spring_motion());
        assert_eq!(spring.away(), Property::new(24.0, 0.0));

        let tween = Animator::new(Motion::Tween {
            ms: 100,
            ease: Ease::OutCubic,
            to: Property::new(8.0, 0.5),
        });
        assert_eq!(tween.away(), Property::new(8.0, 0.5));
    }
}
