//! Windows output monitor: endpoint notifications and the shared claim policy.
//!
//! `IMMNotificationClient` wakes this thread on device/default changes; a
//! one-second tick still runs so a missed event cannot leave the state stale.
//! The claim itself goes through the optional `IPolicyConfig`; when that
//! interface is missing, the monitor follows the system default and says so.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::error::Result;
use crate::platform::windows::audio::{
    ComApartment, default_device_info, enumerator, render_devices,
};
use crate::platform::windows::notify::Notification;
use crate::platform::windows::policy;

use crate::player::hotplug::watch::{ClaimStep, OutputWatch, claim_step};
use crate::player::state::Shared;

/// A failed claim is retried at most this often.
const CLAIM_RETRY: Duration = Duration::from_secs(5);

/// Safety tick; notifications normally wake the loop sooner.
const TICK: Duration = Duration::from_secs(1);

pub(crate) fn spawn(
    shared: Shared,
    output_epoch: Arc<AtomicU64>,
    watch: Arc<Mutex<OutputWatch>>,
    shutdown: Arc<AtomicBool>,
) {
    let _ = thread::Builder::new()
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
    // The notification interface and enumerator live on this thread's MTA and
    // must be released before `_apartment` is.
    let _apartment = ComApartment::initialize()?;
    let enumerator = enumerator()?;
    let notification = Notification::register(&enumerator)?;

    let claim_available = policy::available();
    if !claim_available {
        tracing::info!("IPolicyConfig unavailable; following the system default");
    }

    while !shutdown.load(Ordering::Relaxed) {
        notification.wait(TICK);
        if shutdown.load(Ordering::Relaxed) {
            break;
        }
        if let Err(error) = tick(&shared, &output_epoch, &watch, &enumerator, claim_available) {
            tracing::warn!("output monitor tick: {error}");
        }
    }

    Ok(())
}

fn tick(
    shared: &Shared,
    output_epoch: &Arc<AtomicU64>,
    watch: &Arc<Mutex<OutputWatch>>,
    enumerator: &windows::Win32::Media::Audio::IMMDeviceEnumerator,
    claim_available: bool,
) -> Result<()> {
    let devices = render_devices(enumerator)?;
    let default = default_device_info(enumerator)?;
    let default_id = default.as_ref().map(|device| device.id.clone());
    let Ok(mut watch) = watch.lock() else {
        return Ok(());
    };

    if !watch.seen_sinks {
        if devices.is_empty() {
            return Ok(());
        }
        watch.seen_sinks = true;
    }

    let default_usable = default_id
        .as_ref()
        .is_some_and(|id| devices.iter().any(|device| &device.id == id));
    let default_changed = default_id != watch.seen_default;
    if default_changed {
        tracing::debug!("default output: {default_id:?}");
        watch.seen_default = default_id.clone();
        shared.refresh_output();
    }

    let mut effective = None;
    let mut preferred_effective = None;
    let mut claimed = false;

    if let Some(preference) = watch.preferred.clone() {
        let matched = devices
            .iter()
            .find(|device| {
                preference.matches(
                    &device.id,
                    device.interface.as_deref(),
                    Some(&device.description),
                )
            })
            .cloned();

        match matched {
            Some(device) => {
                let appeared = watch.preferred_name.as_deref() != Some(device.id.as_str());
                watch.preferred_name = Some(device.id.clone());
                if appeared {
                    watch.claim_pending = true;
                    // A device that just (re)appeared gets one clean attempt,
                    // even if the last one was overridden.
                    watch.claim_attempt = None;
                    watch.overridden_by = None;
                }

                let retry_ready = watch
                    .last_claim_failure
                    .is_none_or(|at| at.elapsed() >= CLAIM_RETRY);
                let blocked = !claim_available || shared.native_active.load(Ordering::Relaxed);

                let mut step = claim_step(
                    &mut watch,
                    &device.id,
                    default_id.as_deref(),
                    default_usable,
                    retry_ready,
                    blocked,
                );

                if step == ClaimStep::Claim {
                    match policy::set_default_endpoint(&device.id) {
                        Ok(()) => {
                            tracing::info!("preferred output claimed: {}", device.description);
                            watch.last_claim_failure = None;
                            shared.refresh_output();
                            output_epoch.fetch_add(1, Ordering::Relaxed);
                            claimed = true;
                            step = ClaimStep::Settled;
                        }
                        Err(error) => {
                            tracing::warn!("preferred output claim failed: {error}");
                            // The attempt did not leave this process; forget it
                            // so the retry path applies instead of the
                            // override path.
                            watch.claim_attempt = None;
                            watch.last_claim_failure = Some(Instant::now());
                        }
                    }
                }

                // A blocked claim with no default at all means Windows has no
                // answer; the preferred device is still the best available.
                let unknown_default = step == ClaimStep::Blocked && default_id.is_none();

                if step == ClaimStep::Settled || claimed || unknown_default {
                    preferred_effective = Some(device.description.clone());
                    effective = Some(device);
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
        effective = default_id
            .as_ref()
            .and_then(|id| devices.iter().find(|device| &device.id == id).cloned());
    }

    match effective {
        Some(device) => {
            watch.watched = Some(device.id.clone());
            if let Some(description) = preferred_effective.as_deref() {
                shared.output_recovered(description);
            }
            watch.notice_active = false;

            if default_changed && !claimed {
                output_epoch.fetch_add(1, Ordering::Relaxed);
            }
        }
        None => {
            if !watch.notice_active {
                tracing::warn!("no output device");
                shared.output_lost("输出设备已断开");
                watch.notice_active = true;
            }
        }
    }

    Ok(())
}
