//! Native DSD over PipeWire: profile switching, passthrough setup and streaming.

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use crate::decode::dsd::{DsdLayout, open_raw_with_layout};
use crate::decode::dsd_convert;
use crate::error::{Error, Result};
use crate::hardware_volume::HardwareVolume;
use crate::model::{DsdMode, PlayerState, Track};
use crossbeam_channel::Receiver;

use crate::player::PlayerCommand;
use crate::player::playback::Flow;
use crate::player::state::Shared;

mod device;
mod journal;
mod stream;
/// The test state machine drives `native_tick` without PipeWire; it only needs
/// a raw DSD reader, a control channel and the shared state.
#[cfg(test)]
mod tests;

use device::*;
pub use journal::recover_leftover;
use stream::*;

/// Blocks the producer may run ahead of the passthrough callback.
///
/// The callback must never wait for a file read or a conversion, so the work
/// happens on its own thread and this channel absorbs the jitter. At 16 KB per
/// block a full buffer is a few seconds of DSD.
const BLOCKS_BUFFERED: usize = 512;
/// Blocks read before the stream starts, so the first callbacks do not underrun.
const BLOCKS_PREFILL: usize = 32;

/// How long the passthrough link may take to come up before the attempt is
/// treated as failed. A silent "playing" state is worse than the FIR reader.
const START_DEADLINE: Duration = Duration::from_secs(6);

struct NativeAudioGuard {
    active: Arc<AtomicBool>,
    playing: Arc<AtomicBool>,
    converted: Arc<AtomicBool>,
    hardware: Arc<Mutex<Option<HardwareVolume>>>,
    state: Arc<Mutex<PlayerState>>,
    output_card: Arc<AtomicU32>,
    output_device: Arc<Mutex<Option<String>>>,
    output_epoch: Arc<AtomicU64>,
}

impl Drop for NativeAudioGuard {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Release);
        self.playing.store(false, Ordering::Release);
        self.converted.store(false, Ordering::Release);
        if let Ok(mut hardware) = self.hardware.lock() {
            *hardware = None;
        }
        if let Ok(mut state) = self.state.lock() {
            state.hardware_volume = None;
        }
        // The card profile was restored above; re-resolve the sink so the PCM
        // stream (and its hardware mixer) go back to the current default, not
        // the DSD sink.
        crate::player::refresh_output_info(&self.output_card, &self.output_device);
        self.output_epoch.fetch_add(1, Ordering::Relaxed);
    }
}

pub(super) fn play_native_dsd(
    track: &Arc<Track>,
    rx: &Receiver<PlayerCommand>,
    shared: &Shared,
) -> Result<Option<Flow>> {
    let mode = shared.dsd_mode();
    if mode == DsdMode::Pcm {
        return Ok(None);
    }
    if mode == DsdMode::Dop {
        tracing::warn!("DSD DoP is only implemented for WASAPI; using FIR PCM");
        shared.note_output("DoP 仅在 Windows 可用；已转 PCM");
        return Ok(None);
    }

    // Native DSD negotiates its own rate through the passthrough link; a
    // forced graph rate from a previous PCM track would fight it.
    shared.clear_clock_force();

    let path = Path::new(track.media());
    let (raw_source, header) = match open_raw_with_layout(path) {
        Ok(value) => value,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    // A device's advertised DSD rate is a *range*, not a capability: PipeWire
    // repeats what ALSA claims, and that is routinely wider than what the USB
    // transport or the DAC actually plays. The ceiling is the user's, and both
    // `auto` and `native` obey it, so an over-limit file never touches the card.
    let limit = shared.dsd_max();
    let multiple = header.sample_rate / 44_100;

    // Over the ceiling there is exactly one alternative to PCM: re-modulate the
    // stream down to the mainstream rate and pass *that* through. It is opt-in
    // because the modulator is measurably worse than PCM at the top octave.
    let convert = exceeds_limit(header.sample_rate, limit)
        && shared.dsd_convert()
        && dsd_convert::TARGET_MULTIPLE <= limit;

    if exceeds_limit(header.sample_rate, limit) && !convert {
        let notice = format!("DSD{multiple} 超过上限 DSD{limit}，已转 PCM");

        if mode == DsdMode::Native {
            return Err(Error::Audio(notice));
        }

        tracing::warn!("native DSD skipped: DSD{multiple} above the DSD{limit} ceiling");
        shared.note_output(notice);
        return Ok(None);
    }

    let (reader, layout) = match open_native_source(raw_source, header, convert) {
        Ok(source) => source,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    let audio_guard = NativeAudioGuard {
        active: shared.native_active.clone(),
        playing: shared.native_playing.clone(),
        converted: shared.native_converted.clone(),
        hardware: shared.hardware.clone(),
        state: shared.state.clone(),
        output_card: shared.output_card.clone(),
        output_device: shared.output_device.clone(),
        output_epoch: shared.output_epoch.clone(),
    };

    if convert {
        let target = layout.sample_rate / 44_100;
        shared.note_output(format!("DSD{multiple} → DSD{target}（转换版，非直通）"));
        audio_guard.converted.store(true, Ordering::Release);
    }
    // Set before the release wait: the output thread watches this flag to drop
    // its PCM links, which is what frees the sink for the passthrough stream.
    audio_guard.active.store(true, Ordering::Release);

    let wait_start = Instant::now();
    while (shared.pcm_connected.load(Ordering::Acquire) || pcm_stream_present())
        && wait_start.elapsed() < Duration::from_millis(2000)
    {
        thread::sleep(Duration::from_millis(10));
    }

    if shared.pcm_connected.load(Ordering::Acquire) || pcm_stream_present() {
        let error = Error::Audio("PCM output did not release the DSD sink".into());
        if mode == DsdMode::Native {
            return Err(error);
        }
        tracing::warn!("native DSD unavailable: {error}");
        return Ok(None);
    }

    let setup = match native_setup(&layout) {
        Ok(setup) => setup,
        Err(error) => {
            if mode == DsdMode::Native {
                return Err(error);
            }
            tracing::warn!("native DSD unavailable: {error}");
            return Ok(None);
        }
    };

    // Only now is the output really playing DSD: the release handshake above
    // already marked the transition, but the stream is not native until the
    // passthrough link is up.
    shared.set_hardware(setup.hardware.clone());

    // The file read and, for a converted stream, the whole decimation and
    // re-modulation run on their own thread. Doing that in the passthrough
    // callback is what made the converted path stutter: one 16 KB block is
    // several milliseconds of audio, and a cache miss there is an xrun.
    let stop = Arc::new(AtomicBool::new(false));
    let (blocks, seek, producer) = spawn_source(reader, stop.clone());

    let prefill = Instant::now();
    while blocks.len() < BLOCKS_PREFILL && prefill.elapsed() < Duration::from_secs(2) {
        thread::sleep(Duration::from_millis(5));
    }

    let outcome = native_play(
        track.clone(),
        (blocks, seek, stop, producer),
        &layout,
        setup,
        rx,
        shared,
    );

    // A failed attempt must not cost the user the track: in `Auto` the FIR
    // reader plays it instead. `Native` was an explicit request, so it reports
    // the failure instead of silently changing the sound.
    if let Err(error) = &outcome
        && mode != DsdMode::Native
    {
        tracing::warn!("native DSD failed ({error}); using FIR PCM");
        return Ok(None);
    }

    match outcome {
        Ok(Some(flow)) => Ok(Some(flow)),
        Ok(None) => {
            if mode == DsdMode::Native {
                Err(Error::Audio("native DSD playback unavailable".into()))
            } else {
                Ok(None)
            }
        }
        Err(error) => Err(error),
    }
}
