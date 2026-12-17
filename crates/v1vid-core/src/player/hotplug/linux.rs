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
use crate::sink::{self};

use crate::player::hotplug::watch::{ClaimStep, OutputWatch, claim_step};
use crate::player::state::Shared;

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

/// Everything the monitor knows about one `Audio/Sink` global.
#[derive(Debug, Clone)]
struct SinkNode {
    name: String,
    card_name: Option<String>,
    description: Option<String>,
}

/// Whether a watched sink disappearing is the native DSD card switch.
///
/// The switch puts the card on the `pro-audio` profile: the analog sink is
/// removed and a pro-output sink on the same ALSA card takes its place. That
/// is not an unplug, and reporting it pauses playback and shows a disconnect
/// on every native DSD track. `native` covers the normal case; the same-card
/// check covers the moment before `native_active` is published.
fn is_card_profile_switch(
    native: bool,
    card_name: Option<&str>,
    sinks: &HashMap<u32, SinkNode>,
) -> bool {
    native
        || card_name.is_some_and(|card| {
            sinks
                .values()
                .any(|other| other.card_name.as_deref() == Some(card))
        })
}

pub(crate) fn spawn(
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

            let watched = removed_watch
                .lock()
                .ok()
                .and_then(|watch| watch.watched.clone());

            if watched.as_deref() == Some(node.name.as_str()) {
                // Native DSD switches the card to the pro-audio profile: the
                // analog sink disappears and the pro-output sink takes over.
                // That is the same card, not an unplug, and treating it as a
                // loss pauses playback and shows a disconnect on every DSD
                // track.
                let native = removed_shared.native_active.load(Ordering::Relaxed);
                let profile_switch = is_card_profile_switch(
                    native,
                    node.card_name.as_deref(),
                    &removed_sinks.borrow(),
                );
                if profile_switch {
                    tracing::debug!(
                        "watched output removed during a card profile switch: {}",
                        node.name
                    );
                    return;
                }

                if let Ok(mut watch) = removed_watch.lock() {
                    watch.notice_active = true;
                }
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

        // Borrow the default and sink table for the whole tick so the one-
        // second timer only allocates when state actually changes.
        let default = timer_default.borrow();
        let default_str = default.as_deref();
        let sinks = timer_sinks.borrow();
        let Ok(mut watch) = timer_watch.lock() else {
            return;
        };

        if !watch.seen_sinks {
            if sinks.is_empty() {
                return;
            }
            watch.seen_sinks = true;
        }

        let usable = |name: &str| {
            sinks
                .values()
                .any(|node| node.name == name && !sink::is_virtual_name(&node.name))
        };
        let default_usable = default_str.is_some_and(usable);
        let default_changed = default_str != watch.seen_default.as_deref();
        if default_changed {
            tracing::debug!("default output: {default_str:?}");
            watch.seen_default = default_str.map(str::to_string);
        }
        let native = timer_shared.native_active.load(Ordering::Relaxed);
        if default_changed {
            // Keep the hardware-volume card and its label in step with the
            // sink the stream will follow after the epoch bump below.
            timer_shared.refresh_output();
        }

        // Effective sink: the claimed preferred sink, otherwise the default.
        // These borrow from `sinks` / `default`; only a real state change
        // clones a name into `watch`.
        let mut effective: Option<&str> = None;
        let mut claimed = false;
        let mut preferred_effective: Option<&str> = None;

        // Take the preference out so `watch` can be mutated by the claim
        // state machine without cloning its three strings every tick.
        let preference = watch.preferred.take();
        if let Some(preference) = preference.as_ref() {
            let matched = sinks.values().find(|node| {
                !sink::is_virtual_name(&node.name)
                    && preference.matches(
                        &node.name,
                        node.card_name.as_deref(),
                        node.description.as_deref(),
                    )
            });

            match matched {
                Some(node) => {
                    let appeared = watch.preferred_name.as_deref() != Some(node.name.as_str());
                    if appeared {
                        watch.preferred_name = Some(node.name.clone());
                        watch.claim_pending = true;
                        // A device that just (re)appeared gets one clean
                        // attempt, even if the last one was overridden.
                        watch.claim_attempt = None;
                        watch.overridden_by = None;
                    }

                    let retry_ready = watch
                        .last_claim_failure
                        .is_none_or(|at| at.elapsed() >= CLAIM_RETRY);
                    let blocked = timer_shared.native_active.load(Ordering::Relaxed);

                    let mut step = claim_step(
                        &mut watch,
                        &node.name,
                        default_str,
                        default_usable,
                        retry_ready,
                        blocked,
                    );

                    if step == ClaimStep::Claim {
                        match sink::select_sink(&node.name) {
                            Ok(_) => {
                                tracing::info!("preferred output claimed: {}", node.name);
                                watch.last_claim_failure = None;
                                timer_epoch.fetch_add(1, Ordering::Relaxed);
                                timer_shared.refresh_output();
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
                    let unknown_default = step == ClaimStep::Blocked && default_str.is_none();

                    if step == ClaimStep::Settled || claimed || unknown_default {
                        preferred_effective =
                            Some(node.description.as_deref().unwrap_or(node.name.as_str()));
                        effective = Some(node.name.as_str());
                    }
                }
                None => {
                    watch.preferred_name = None;
                    // Stay armed: the device may still show up after the daemon.
                    watch.claim_pending = true;
                }
            }
        }
        watch.preferred = preference;

        if effective.is_none() {
            effective = default_str;
        }

        match effective {
            Some(name) => {
                if usable(name) {
                    if watch.watched.as_deref() != Some(name) {
                        watch.watched = Some(name.to_string());
                    }
                    if let Some(description) = preferred_effective {
                        timer_shared.output_recovered(description);
                    }
                    watch.notice_active = false;

                    if default_changed && !claimed {
                        timer_epoch.fetch_add(1, Ordering::Relaxed);
                    }
                } else if !watch.notice_active && !native {
                    tracing::warn!("output unavailable: {name}");
                    timer_shared.output_lost(format!("输出设备已断开：{name}"));
                    watch.notice_active = true;
                }
            }
            None => {
                if !watch.notice_active && !native {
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
    fn a_pro_sink_on_the_same_card_is_not_an_unplug() {
        let mut sinks = HashMap::new();
        sinks.insert(
            1,
            SinkNode {
                name: "pro-output".into(),
                card_name: Some("LETECIEL".into()),
                description: None,
            },
        );

        assert!(is_card_profile_switch(false, Some("LETECIEL"), &sinks));
        assert!(is_card_profile_switch(true, Some("OTHER"), &HashMap::new()));
        assert!(!is_card_profile_switch(false, Some("OTHER"), &sinks));
        assert!(!is_card_profile_switch(false, None, &sinks));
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
