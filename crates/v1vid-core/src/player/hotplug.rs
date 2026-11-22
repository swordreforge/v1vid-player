//! Output hotplug monitoring and preferred-sink claiming.
//!
//! A dedicated PipeWire connection watches `Audio/Sink` globals and the `default`
//! metadata object, so the system default is known from events rather than by
//! asking `pactl`. A one-second timer applies the policy below. The configured
//! preferred sink is claimed
//! (made the system default) when the daemon starts, when it appears, and when
//! the current default becomes unusable; a later default chosen by another
//! application is followed instead of being fought over.
//!
//! If the sink carrying audio disappears, playback is paused and a notice is
//! exposed through `PlayerState.output_notice`. When the preferred sink is back
//! the notice turns into a "press play" hint; playback is never resumed
//! automatically.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pipewire as pw;

use crate::error::{Error, Result};
use crate::output::{self, OutputPreference};

use super::state::Shared;

/// A failed `pactl set-default-sink` is retried at most this often.
const CLAIM_RETRY: Duration = Duration::from_secs(5);

/// Metadata key PipeWire uses for the system default output.
const DEFAULT_SINK_KEY: &str = "default.audio.sink";

/// The `default` metadata object, kept alive while it exists.
struct DefaultMetadata {
    id: u32,
    _proxy: pw::metadata::Metadata,
    _listener: pw::metadata::MetadataListener,
}

/// Node name from a `default.audio.sink` value, which PipeWire stores as
/// `{"name":"<node.name>"}`.
fn default_sink_name_from_metadata(value: &str) -> Option<String> {
    let parsed: serde_json::Value = serde_json::from_str(value).ok()?;
    parsed
        .get("name")?
        .as_str()
        .filter(|name| !name.is_empty())
        .map(str::to_string)
}

/// Binds the `default` metadata object the first time it is seen and keeps the
/// default sink name in `default_sink` up to date.
fn bind_default_metadata(
    registry: &pw::registry::RegistryRc,
    global: &pw::registry::GlobalObject<&pw::spa::utils::dict::DictRef>,
    bound: &RefCell<Option<DefaultMetadata>>,
    default_sink: &Rc<RefCell<Option<String>>>,
) {
    let is_default = global
        .props
        .as_ref()
        .and_then(|props| props.get("metadata.name"))
        == Some("default");
    if !is_default || bound.borrow().is_some() {
        return;
    }

    let proxy: pw::metadata::Metadata = match registry.bind(global) {
        Ok(proxy) => proxy,
        Err(error) => {
            tracing::warn!("default metadata bind: {error}");
            return;
        }
    };

    let current = default_sink.clone();
    let listener = proxy
        .add_listener_local()
        .property(move |subject, key, _type, value| {
            // The `default` metadata object also carries per-client entries
            // (`target.node` and friends) keyed by subject. A client going away
            // sends `key = None` for its own subject; that is not the system
            // default and must not clear it.
            if subject != 0 {
                return 0;
            }
            // PipeWire sends the existing properties when the listener is added,
            // so the first default is known without asking anyone.
            if key.is_none() || key == Some(DEFAULT_SINK_KEY) {
                *current.borrow_mut() = value.and_then(default_sink_name_from_metadata);
            }
            0
        })
        .register();

    *bound.borrow_mut() = Some(DefaultMetadata {
        id: global.id,
        _proxy: proxy,
        _listener: listener,
    });
}

/// Whether the preferred sink takes over the system default.
///
/// It is claimed at startup, when it (re)appears, and when the current default
/// is unusable. A real default chosen by the user or another application is
/// respected instead of being fought over.
fn should_claim(claim_pending: bool, already_default: bool, default_usable: bool) -> bool {
    !already_default && (claim_pending || !default_usable)
}

/// Whether the default we saw after a claim is still the default.
///
/// `overridden_by` is `Some(value)` once a claim failed to become the default,
/// where `value` is what took its place (`None` = no default at all). While
/// that value is unchanged, claiming again would only start a fight with
/// whatever policy currently owns the default — Sunshine's virtual sink, for
/// one, re-asserts itself after every `pactl set-default-sink`.
fn still_overridden(overridden_by: Option<&Option<String>>, default: Option<&str>) -> bool {
    match overridden_by {
        Some(held) => held.as_deref() == default,
        None => false,
    }
}

/// What the monitor should do about the default on one tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClaimStep {
    /// The preferred sink already is the default.
    Settled,
    /// Make the preferred sink the default.
    Claim,
    /// Leave the default alone (someone else owns it, or policy says so).
    Blocked,
}

/// The claim state machine, split out so the "never claim every second" rule
/// can be tested without PipeWire.
fn claim_step(
    watch: &mut OutputWatch,
    preferred_name: &str,
    default: Option<&str>,
    default_usable: bool,
    retry_ready: bool,
    native: bool,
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
    // immediately undoes must not be repeated: Sunshine's virtual sink, for
    // one, rewrites the default after every `pactl set-default-sink`, so
    // re-claiming once per second both floods the log and pops the DAC on
    // every switch.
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

    if native || !retry_ready || !should_claim(watch.claim_pending, false, default_usable) {
        return ClaimStep::Blocked;
    }

    // Record the attempt before returning, so the next tick can judge it even
    // if the caller fails to report the outcome back.
    watch.claim_pending = false;
    watch.claim_attempt = Some(preferred_name.to_string());
    ClaimStep::Claim
}

/// Everything the monitor knows about one `Audio/Sink` global.
#[derive(Debug, Clone)]
struct SinkNode {
    name: String,
    card_name: Option<String>,
    description: Option<String>,
}

#[derive(Default)]
pub(super) struct OutputWatch {
    /// Sink currently carrying audio; removal of this node pauses playback.
    pub(super) watched: Option<String>,
    pub(super) preferred: Option<OutputPreference>,
    /// Node name the preference matched on the previous tick.
    pub(super) preferred_name: Option<String>,
    /// Claim the preferred sink on the next tick even if another real sink is
    /// the default (startup, appearance, explicit selection).
    pub(super) claim_pending: bool,
    /// A loss notice is showing, so it is not re-issued every second.
    pub(super) notice_active: bool,
    pub(super) last_claim_failure: Option<Instant>,
    pub(super) seen_default: Option<String>,
    /// Sink we made the default on the last successful claim, until the next
    /// tick confirms whether the default actually moved to it.
    pub(super) claim_attempt: Option<String>,
    /// What held the default right after a claim that did not stick. While it
    /// stays the same, claiming again is pointless.
    pub(super) overridden_by: Option<Option<String>>,
    /// The registry has delivered at least one snapshot; an empty map before
    /// that is startup noise, not an unplugged system.
    pub(super) seen_sinks: bool,
}

pub(super) fn spawn(
    shared: Shared,
    output_epoch: Arc<AtomicU64>,
    watch: Arc<Mutex<OutputWatch>>,
    shutdown: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("v1vid-output-monitor".into())
        .spawn(move || {
            if let Err(error) = run(shared, output_epoch, watch, shutdown) {
                tracing::warn!("output monitor: {error}");
            }
        });
}

fn run(
    shared: Shared,
    output_epoch: Arc<AtomicU64>,
    watch: Arc<Mutex<OutputWatch>>,
    shutdown: Arc<AtomicBool>,
) -> Result<()> {
    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|error| Error::Audio(format!("output monitor loop: {error}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| Error::Audio(format!("output monitor context: {error}")))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| Error::Audio(format!("output monitor connect: {error}")))?;
    let registry = core
        .get_registry_rc()
        .map_err(|error| Error::Audio(format!("output monitor registry: {error}")))?;

    let sinks: Rc<RefCell<HashMap<u32, SinkNode>>> = Rc::new(RefCell::new(HashMap::new()));
    let default_sink: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let default_metadata: Rc<RefCell<Option<DefaultMetadata>>> = Rc::new(RefCell::new(None));

    let global_sinks = sinks.clone();
    let removed_sinks = sinks.clone();
    let removed_watch = watch.clone();
    let removed_shared = shared.clone();
    let bind_registry = registry.clone();
    let bind_metadata = default_metadata.clone();
    let bind_default = default_sink.clone();
    let removed_metadata = default_metadata.clone();
    let removed_default = default_sink.clone();

    let _listener = registry
        .add_listener_local()
        .global(move |global| {
            if global.type_ == pw::types::ObjectType::Metadata {
                bind_default_metadata(&bind_registry, global, &bind_metadata, &bind_default);
                return;
            }

            let Some(props) = global.props else {
                return;
            };
            if props.get("media.class") != Some("Audio/Sink") {
                return;
            }
            let Some(name) = props.get("node.name") else {
                return;
            };

            let node = SinkNode {
                name: name.to_string(),
                card_name: props.get("api.alsa.card.name").map(str::to_string),
                description: props
                    .get("node.description")
                    .or_else(|| props.get("node.nick"))
                    .map(str::to_string),
            };

            global_sinks.borrow_mut().insert(global.id, node);
        })
        .global_remove(move |id| {
            let is_default_metadata = removed_metadata
                .borrow()
                .as_ref()
                .is_some_and(|bound| bound.id == id);
            if is_default_metadata {
                // Dropping the proxy and listener unregisters them; the default is
                // unknown until the object comes back.
                removed_metadata.borrow_mut().take();
                removed_default.borrow_mut().take();
                return;
            }

            let Some(node) = removed_sinks.borrow_mut().remove(&id) else {
                return;
            };

            let watched = removed_watch.lock().ok().and_then(|mut watch| {
                let watched = watch.watched.clone();
                if watched.as_deref() == Some(node.name.as_str()) {
                    watch.notice_active = true;
                }
                watched
            });

            if watched.as_deref() == Some(node.name.as_str()) {
                tracing::info!("watched output removed: {}", node.name);
                removed_shared.output_lost(format!("输出设备已断开：{}", node.name));
            }
        })
        .register();

    let timer_loop = mainloop.clone();
    let timer_sinks = sinks;
    let timer_default = default_sink;
    let timer_watch = watch;
    let timer_shared = shared;
    let timer_epoch = output_epoch;
    let timer_shutdown = shutdown;
    let timer = mainloop.loop_().add_timer(move |_| {
        if timer_shutdown.load(Ordering::Relaxed) {
            timer_loop.quit();
            return;
        }

        let default = timer_default.borrow().clone();
        let snapshot: Vec<SinkNode> = timer_sinks.borrow().values().cloned().collect();
        let Ok(mut watch) = timer_watch.lock() else {
            return;
        };

        if !watch.seen_sinks {
            if snapshot.is_empty() {
                return;
            }
            watch.seen_sinks = true;
        }

        let usable = |name: &str| {
            snapshot
                .iter()
                .any(|node| node.name == name && !output::is_virtual_name(&node.name))
        };
        let default_usable = default.as_deref().is_some_and(usable);
        let default_changed = default != watch.seen_default;
        if default_changed {
            tracing::debug!("default output: {default:?}");
            watch.seen_default = default.clone();
        }

        // Effective sink: the claimed preferred sink, otherwise the default.
        let mut effective: Option<(String, Option<String>)> = None;
        let mut claimed = false;
        let mut preferred_effective: Option<String> = None;

        if let Some(preference) = watch.preferred.clone() {
            let matched = snapshot
                .iter()
                .find(|node| {
                    !output::is_virtual_name(&node.name)
                        && preference.matches(
                            &node.name,
                            node.card_name.as_deref(),
                            node.description.as_deref(),
                        )
                })
                .cloned();

            match matched {
                Some(node) => {
                    let appeared = watch.preferred_name.as_deref() != Some(node.name.as_str());
                    watch.preferred_name = Some(node.name.clone());
                    if appeared {
                        watch.claim_pending = true;
                        // A device that just (re)appeared gets one clean
                        // attempt, even if the last one was overridden.
                        watch.claim_attempt = None;
                        watch.overridden_by = None;
                    }

                    let retry_ready = watch
                        .last_claim_failure
                        .is_none_or(|at| at.elapsed() >= CLAIM_RETRY);
                    let native = timer_shared.native_active.load(Ordering::Relaxed);

                    let mut step = claim_step(
                        &mut watch,
                        &node.name,
                        default.as_deref(),
                        default_usable,
                        retry_ready,
                        native,
                    );

                    if step == ClaimStep::Claim {
                        match output::select_sink(&node.name) {
                            Ok(_) => {
                                tracing::info!("preferred output claimed: {}", node.name);
                                watch.last_claim_failure = None;
                                timer_epoch.fetch_add(1, Ordering::Relaxed);
                                claimed = true;
                                step = ClaimStep::Settled;
                            }
                            Err(error) => {
                                tracing::warn!("preferred output claim failed: {error}");
                                // The attempt did not leave this process;
                                // forget it so the retry path applies instead
                                // of the override path.
                                watch.claim_attempt = None;
                                watch.last_claim_failure = Some(Instant::now());
                            }
                        }
                    }

                    // A blocked claim with no default at all means the metadata
                    // has nothing to say (or does not reach us); the sink we
                    // just made the default is still the best answer, and
                    // treating the silence as "no output" would pause playback
                    // for no reason.
                    let unknown_default = step == ClaimStep::Blocked && default.is_none();

                    if step == ClaimStep::Settled || claimed || unknown_default {
                        preferred_effective = Some(
                            node.description
                                .clone()
                                .unwrap_or_else(|| node.name.clone()),
                        );
                        effective = Some((node.name.clone(), node.description.clone()));
                    }
                }
                None => {
                    watch.preferred_name = None;
                    // Stay armed: the device may still show up after the daemon.
                    watch.claim_pending = true;
                }
            }
        }

        if effective.is_none() {
            effective = default.as_ref().map(|name| {
                let description = snapshot
                    .iter()
                    .find(|node| &node.name == name)
                    .and_then(|node| node.description.clone());
                (name.clone(), description)
            });
        }

        match effective {
            Some((name, _)) => {
                if usable(&name) {
                    watch.watched = Some(name.clone());
                    if let Some(description) = preferred_effective.as_deref() {
                        timer_shared.output_recovered(description);
                    }
                    watch.notice_active = false;

                    if default_changed && !claimed {
                        timer_epoch.fetch_add(1, Ordering::Relaxed);
                    }
                } else if !watch.notice_active {
                    tracing::warn!("output unavailable: {name}");
                    timer_shared.output_lost(format!("输出设备已断开：{name}"));
                    watch.notice_active = true;
                }
            }
            None => {
                if !watch.notice_active {
                    tracing::warn!("no output sink");
                    timer_shared.output_lost("输出设备已断开");
                    watch.notice_active = true;
                }
            }
        }
    });

    let timer_result =
        timer.update_timer(Some(Duration::from_secs(1)), Some(Duration::from_secs(1)));
    if let Err(error) = timer_result.into_result() {
        return Err(Error::Audio(format!("output monitor timer: {error}")));
    }

    mainloop.run();
    Ok(())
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
        // A claim that was undone leaves the default at the competing sink.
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

        // Startup: the metadata has no default yet, so claim once.
        assert_eq!(
            claim_step(&mut watch, name, None, false, true, false),
            ClaimStep::Claim
        );
        // The claim recorded the attempt; the default metadata never shows it
        // (missing or broken) — that must not become a 1 Hz loop.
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
        // The competing default survived our claim: block, and keep blocking
        // while it stays.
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

    #[test]
    fn reads_the_default_sink_from_metadata() {
        assert_eq!(
            default_sink_name_from_metadata(r#"{"name":"alsa_output.usb-x"}"#).as_deref(),
            Some("alsa_output.usb-x")
        );
        assert_eq!(default_sink_name_from_metadata(r#"{"name":""}"#), None);
        assert_eq!(default_sink_name_from_metadata(r#"{"other":1}"#), None);
        assert_eq!(default_sink_name_from_metadata("not json"), None);
    }
}
