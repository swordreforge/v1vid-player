//! Output-claim policy shared by the platform monitors.
//!
//! The Linux monitor feeds this from PipeWire events, the Windows monitor from
//! `IMMNotificationClient`. Keeping the state machine here means the two
//! backends cannot drift on the "never claim every second" rule.

use std::time::Instant;

use crate::sink::OutputPreference;

#[derive(Default)]
pub(crate) struct OutputWatch {
    /// Device currently carrying audio; removal of it pauses playback.
    pub(crate) watched: Option<String>,
    pub(crate) preferred: Option<OutputPreference>,
    /// Device name the preference matched on the previous tick.
    pub(crate) preferred_name: Option<String>,
    /// Claim the preferred output on the next tick even if another real output
    /// is the default (startup, appearance, explicit selection).
    pub(crate) claim_pending: bool,
    /// A loss notice is showing, so it is not re-issued every second.
    pub(crate) notice_active: bool,
    pub(crate) last_claim_failure: Option<Instant>,
    pub(crate) seen_default: Option<String>,
    /// Output we made the default on the last attempt, until the next tick
    /// confirms whether the default actually moved to it.
    pub(crate) claim_attempt: Option<String>,
    /// What held the default right after a claim that did not stick. While it
    /// stays the same, claiming again is pointless.
    pub(crate) overridden_by: Option<Option<String>>,
    /// The monitor has delivered at least one snapshot; empty before that is
    /// startup noise, not an unplugged system.
    pub(crate) seen_sinks: bool,
}

/// What the monitor should do about the default on one tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClaimStep {
    /// The preferred output already is the default.
    Settled,
    /// Make the preferred output the default.
    Claim,
    /// Leave the default alone (someone else owns it, or policy says so).
    Blocked,
}

/// Whether the preferred output takes over the system default.
///
/// It is claimed at startup, when it (re)appears, and when the current default
/// is unusable. A real default chosen by the user or another application is
/// respected instead of being fought over.
pub(crate) fn should_claim(
    claim_pending: bool,
    already_default: bool,
    default_usable: bool,
) -> bool {
    !already_default && (claim_pending || !default_usable)
}

/// Whether the default we saw after a claim is still the default.
///
/// `overridden_by` is `Some(value)` once a claim failed to become the default,
/// where `value` is what took its place (`None` = no default at all). While
/// that value is unchanged, claiming again would only start a fight with
/// whatever policy currently owns the default — Sunshine's virtual sink, for
/// one, re-asserts itself after every default change.
pub(crate) fn still_overridden(
    overridden_by: Option<&Option<String>>,
    default: Option<&str>,
) -> bool {
    match overridden_by {
        Some(held) => held.as_deref() == default,
        None => false,
    }
}

/// The claim state machine, split out so the "never claim every second" rule
/// can be tested without a platform backend.
pub(crate) fn claim_step(
    watch: &mut OutputWatch,
    preferred_name: &str,
    default: Option<&str>,
    default_usable: bool,
    retry_ready: bool,
    blocked: bool,
) -> ClaimStep {
    if default == Some(preferred_name) {
        if watch.overridden_by.is_some() {
            tracing::info!("preferred output is the default again: {preferred_name}");
        }
        watch.claim_pending = false;
        watch.claim_attempt = None;
        watch.overridden_by = None;
        return ClaimStep::Settled;
    }

    // Judge the claim we sent on the previous tick. A claim that another policy
    // immediately undoes must not be repeated.
    if let Some(attempt) = watch.claim_attempt.take() {
        tracing::info!(
            "preferred output did not stay default: claimed {attempt}, default is {default:?}"
        );
        watch.overridden_by = Some(default.map(str::to_string));
    }

    if still_overridden(watch.overridden_by.as_ref(), default) {
        return ClaimStep::Blocked;
    }

    // Whatever held the default is gone; policy decides afresh.
    watch.overridden_by = None;

    if blocked || !retry_ready || !should_claim(watch.claim_pending, false, default_usable) {
        return ClaimStep::Blocked;
    }

    // Record the attempt before returning, so the next tick can judge it even
    // if the caller fails to report the outcome back.
    watch.claim_pending = false;
    watch.claim_attempt = Some(preferred_name.to_string());
    ClaimStep::Claim
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn claims_when_starting_or_appearing() {
        assert!(should_claim(true, false, true));
        assert!(should_claim(true, false, false));
    }

    #[test]
    fn claims_when_the_default_broke() {
        assert!(should_claim(false, false, false));
    }

    #[test]
    fn leaves_a_working_default_alone() {
        assert!(!should_claim(false, false, true));
    }

    #[test]
    fn does_not_reclaim_when_already_default() {
        assert!(!should_claim(true, true, true));
    }

    #[test]
    fn an_overridden_claim_blocks_reclaiming_until_the_default_changes() {
        // A claim that was undone leaves the default at the competing device.
        let held = Some(Some("sink-sunshine-stereo".to_string()));
        assert!(still_overridden(
            held.as_ref(),
            Some("sink-sunshine-stereo")
        ));
        // The competing default disappearing (or being replaced) re-arms us.
        assert!(!still_overridden(held.as_ref(), None));
        assert!(!still_overridden(held.as_ref(), Some("alsa_output.usb-x")));
        // Nothing was taken away, so nothing is blocked.
        assert!(!still_overridden(None, Some("alsa_output.usb-x")));
    }

    #[test]
    fn a_missing_default_after_a_claim_is_also_an_override() {
        let held = Some(None);
        assert!(still_overridden(held.as_ref(), None));
        assert!(!still_overridden(held.as_ref(), Some("alsa_output.usb-x")));
    }

    fn watch_with_pending_claim() -> OutputWatch {
        OutputWatch {
            claim_pending: true,
            ..OutputWatch::default()
        }
    }

    #[test]
    fn claims_at_startup_then_stops_when_the_default_is_still_missing() {
        let mut watch = watch_with_pending_claim();
        let name = "alsa_output.usb-dac";

        // Startup: the default metadata has no default yet, so claim once.
        assert_eq!(
            claim_step(&mut watch, name, None, false, true, false),
            ClaimStep::Claim
        );
        // The claim recorded the attempt; the default never shows it — that
        // must not become a 1 Hz loop.
        assert_eq!(
            claim_step(&mut watch, name, None, false, true, false),
            ClaimStep::Blocked
        );
        for _ in 0..5 {
            assert_eq!(
                claim_step(&mut watch, name, None, false, true, false),
                ClaimStep::Blocked
            );
        }
    }

    #[test]
    fn a_claim_that_another_policy_undid_is_not_repeated() {
        let mut watch = watch_with_pending_claim();
        let name = "alsa_output.usb-dac";
        let sunshine = Some("sink-sunshine-stereo");

        assert_eq!(
            claim_step(&mut watch, name, sunshine, false, true, false),
            ClaimStep::Claim
        );
        for _ in 0..5 {
            assert_eq!(
                claim_step(&mut watch, name, sunshine, false, true, false),
                ClaimStep::Blocked
            );
        }

        // Once the competing default goes away, a broken default justifies one
        // new attempt (the old default was unusable).
        assert_eq!(
            claim_step(&mut watch, name, None, false, true, false),
            ClaimStep::Claim
        );
    }

    #[test]
    fn a_working_default_from_another_app_is_followed_after_an_override() {
        let mut watch = watch_with_pending_claim();
        let name = "alsa_output.usb-dac";

        assert_eq!(
            claim_step(
                &mut watch,
                name,
                Some("sink-sunshine-stereo"),
                true,
                true,
                false
            ),
            ClaimStep::Claim
        );
        assert_eq!(
            claim_step(
                &mut watch,
                name,
                Some("sink-sunshine-stereo"),
                true,
                true,
                false
            ),
            ClaimStep::Blocked
        );

        // A different, usable default: nothing to fight about.
        assert_eq!(
            claim_step(
                &mut watch,
                name,
                Some("alsa_output.internal"),
                true,
                true,
                false
            ),
            ClaimStep::Blocked
        );
    }

    #[test]
    fn settles_without_claiming_once_the_preferred_sink_is_the_default() {
        let mut watch = watch_with_pending_claim();
        watch.claim_attempt = Some("alsa_output.usb-dac".to_string());
        watch.overridden_by = Some(Some("sink-sunshine-stereo".to_string()));

        assert_eq!(
            claim_step(
                &mut watch,
                "alsa_output.usb-dac",
                Some("alsa_output.usb-dac"),
                true,
                true,
                false
            ),
            ClaimStep::Settled
        );
        assert!(watch.overridden_by.is_none());
        assert!(watch.claim_attempt.is_none());
        assert!(!watch.claim_pending);
    }
}
