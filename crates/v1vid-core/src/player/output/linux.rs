//! PipeWire PCM output: stream setup, audio callback and DSP application.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::pod::Pod;

use crate::crossfeed::Crossfeed;
use crate::eq::{EqControl, EqProcessor, soft_limit};
use crate::equal_loudness::{EqualLoudness, EqualLoudnessControl};
use crate::error::{Error, Result};
use crate::model::CrossfeedMode;

use super::super::CHANNELS;
use super::super::cpu::{isolated_cpus, pin_current_thread};

struct OutputData {
    consumer: rtrb::Consumer<f32>,
    paused: Arc<AtomicBool>,
    volume: Arc<AtomicU32>,
    position: Arc<AtomicU64>,
    flush_epoch: Arc<AtomicU64>,
    flush_ack: Arc<AtomicU64>,
    seen_epoch: u64,
    eq: EqProcessor,
    eq_control: Arc<EqControl>,
    seen_eq_version: u64,
    seen_eq_rate: f32,
    equal_loudness: EqualLoudness,
    equal_loudness_control: Arc<EqualLoudnessControl>,
    stream_rate: Arc<AtomicU32>,
    crossfeed: Crossfeed,
    crossfeed_mode: Arc<AtomicU8>,
}

pub(crate) struct AudioControl {
    pub(crate) paused: Arc<AtomicBool>,
    pub(crate) volume: Arc<AtomicU32>,
    pub(crate) position: Arc<AtomicU64>,
    pub(crate) flush_epoch: Arc<AtomicU64>,
    pub(crate) flush_ack: Arc<AtomicU64>,
    pub(crate) native_active: Arc<AtomicBool>,
    pub(crate) level: Arc<AtomicU32>,
    pub(crate) pcm_connected: Arc<AtomicBool>,
    pub(crate) eq: Arc<EqControl>,
    pub(crate) equal_loudness: Arc<EqualLoudnessControl>,
    pub(crate) crossfeed: Arc<AtomicU8>,
    pub(crate) audio_mode: Arc<AtomicU8>,
    pub(crate) requested_rate: Arc<AtomicU32>,
    pub(crate) stream_rate: Arc<AtomicU32>,
    pub(crate) output_epoch: Arc<AtomicU64>,
}

/// x86 denormals are an order of magnitude slower than normal floats, and
/// this stream stays connected while idle, so every filter tail eventually
/// decays into the subnormal range. Flush-to-zero and denormals-are-zero are
/// the standard audio-thread fix; this only changes the callback thread's
/// MXCSR, not the rest of the process.
#[cfg(target_arch = "x86_64")]
fn enable_flush_to_zero() {
    // Bit 15: flush-to-zero; bit 6: denormals-are-zero.
    const FTZ: u32 = 0x8000;
    const DAZ: u32 = 0x0040;
    // SAFETY: MXCSR only controls floating-point behaviour on this thread;
    // the rounding mode and exception masks are left untouched. The
    // deprecated `_mm_getcsr`/`_mm_setcsr` intrinsics are replaced with the
    // same two instructions.
    unsafe {
        let mut control: u32 = 0;
        std::arch::asm!(
            "stmxcsr [{}]",
            in(reg) &mut control,
            options(nostack, preserves_flags)
        );
        control |= FTZ | DAZ;
        std::arch::asm!(
            "ldmxcsr [{}]",
            in(reg) &control,
            options(nostack, preserves_flags, readonly)
        );
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn enable_flush_to_zero() {}

pub(crate) fn run_audio(consumer: rtrb::Consumer<f32>, control: AudioControl) -> Result<()> {
    let AudioControl {
        paused,
        volume,
        position,
        flush_epoch,
        flush_ack,
        native_active,
        level,
        pcm_connected,
        eq,
        equal_loudness,
        crossfeed,
        audio_mode,
        requested_rate,
        stream_rate,
        output_epoch,
    } = control;

    pw::init();

    let mainloop = pw::main_loop::MainLoopRc::new(None)
        .map_err(|error| Error::Audio(format!("main loop: {error}")))?;
    let context = pw::context::ContextRc::new(&mainloop, None)
        .map_err(|error| Error::Audio(format!("context: {error}")))?;
    let core = context
        .connect_rc(None)
        .map_err(|error| Error::Audio(format!("connect: {error}")))?;

    let stream = pw::stream::StreamRc::new(
        core.clone(),
        "v1vid playback",
        properties! {
            *pw::keys::MEDIA_TYPE => "Audio",
            *pw::keys::MEDIA_ROLE => "Music",
            *pw::keys::MEDIA_CATEGORY => "Playback",
            *pw::keys::AUDIO_CHANNELS => "2",
            *pw::keys::NODE_ALWAYS_PROCESS => "true",
            *pw::keys::NODE_PAUSE_ON_IDLE => "false",
        },
    )
    .map_err(|error| Error::Audio(format!("stream: {error}")))?;

    let data = OutputData {
        consumer,
        paused,
        volume,
        position,
        flush_epoch,
        flush_ack,
        seen_epoch: 0,
        eq: EqProcessor::default(),
        eq_control: eq,
        seen_eq_version: 0,
        seen_eq_rate: 0.0,
        equal_loudness: EqualLoudness::default(),
        equal_loudness_control: equal_loudness,
        stream_rate: stream_rate.clone(),
        crossfeed: Crossfeed::new(),
        crossfeed_mode: crossfeed,
    };

    let process_native = native_active.clone();
    let process_mode = audio_mode.clone();
    let pin_cpus = isolated_cpus();
    let pinned = AtomicBool::new(false);
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .process(move |stream, data| {
            if !pinned.swap(true, Ordering::Relaxed) {
                enable_flush_to_zero();
                if pin_current_thread(&pin_cpus) {
                    tracing::info!("audio thread pinned to CPUs {pin_cpus:?}");
                }
            }

            let Some(mut buffer) = stream.dequeue_buffer() else {
                return;
            };

            let datas = buffer.datas_mut();
            if datas.is_empty() {
                return;
            }

            let output = &mut datas[0];
            let stride = std::mem::size_of::<f32>() * CHANNELS;

            if process_native.load(Ordering::Relaxed) {
                level.store(0.0f32.to_bits(), Ordering::Relaxed);
                let length = output.data().map(|data| data.len()).unwrap_or(0);
                if let Some(slice) = output.data() {
                    slice.fill(0);
                }
                let chunk = output.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = stride as _;
                *chunk.size_mut() = length as _;
                data.eq.reset();
                data.crossfeed.reset();
                data.equal_loudness.reset();
                return;
            }

            let epoch = data.flush_epoch.load(Ordering::Acquire);
            if epoch != data.seen_epoch {
                while data.consumer.pop().is_ok() {}
                data.eq.reset();
                data.crossfeed.reset();
                data.equal_loudness.reset();
                data.seen_epoch = epoch;
                data.flush_ack.store(epoch, Ordering::Release);
            }

            let paused = data.paused.load(Ordering::Relaxed);
            // Bit-perfect output must not modify the samples at all.
            let bitperfect = crate::model::AudioMode::from_u8(process_mode.load(Ordering::Relaxed))
                == crate::model::AudioMode::Bitperfect;
            let gain = if bitperfect {
                1.0
            } else {
                f32::from_bits(data.volume.load(Ordering::Relaxed))
            };
            let eq_enabled = !bitperfect && data.eq_control.enabled();
            let crossfeed_mode = if bitperfect {
                CrossfeedMode::Off
            } else {
                CrossfeedMode::from_u8(data.crossfeed_mode.load(Ordering::Relaxed))
            };
            data.crossfeed.set_mode(crossfeed_mode);
            // `follow` reconnects at the track rate without bumping the preset
            // version, so pass the connected rate and let `apply` rebuild.
            let sample_rate = data.stream_rate.load(Ordering::Relaxed).max(1) as f32;
            data.eq_control.apply(
                &mut data.eq,
                &mut data.seen_eq_version,
                sample_rate,
                &mut data.seen_eq_rate,
            );
            if bitperfect {
                // Bit-perfect must not touch the samples, including the
                // loudness shelves' state.
                data.equal_loudness.reset();
            } else {
                data.equal_loudness_control
                    .apply(&mut data.equal_loudness, sample_rate, gain);
            }
            // The processor stays active while it fades out after the switch
            // is turned off; `process` becomes a passthrough once it settles.
            let loudness_enabled = !bitperfect && data.equal_loudness.active();
            let effects_enabled =
                eq_enabled || crossfeed_mode != CrossfeedMode::Off || loudness_enabled;

            let mut frames = 0usize;
            let mut peak = 0.0f32;

            if let Some(slice) = output.data() {
                frames = slice.len() / stride;

                for frame in 0..frames {
                    if paused {
                        let offset = frame * stride;
                        slice[offset..offset + stride].fill(0);
                        continue;
                    }

                    let left = data.consumer.pop().unwrap_or(0.0);
                    let right = data.consumer.pop().unwrap_or(0.0);
                    let (left, right) = if eq_enabled {
                        data.eq.process(left, right)
                    } else {
                        (left, right)
                    };
                    let (left, right) = if crossfeed_mode != CrossfeedMode::Off {
                        data.crossfeed.process(left, right)
                    } else {
                        (left, right)
                    };
                    let (left, right) = if loudness_enabled {
                        data.equal_loudness.process(left, right)
                    } else {
                        (left, right)
                    };

                    let left = if effects_enabled {
                        soft_limit(left * gain)
                    } else {
                        (left * gain).clamp(-1.0, 1.0)
                    };
                    let right = if effects_enabled {
                        soft_limit(right * gain)
                    } else {
                        (right * gain).clamp(-1.0, 1.0)
                    };

                    peak = peak.max(left.abs()).max(right.abs());

                    let offset = frame * stride;
                    slice[offset..offset + 4].copy_from_slice(&left.to_le_bytes());
                    slice[offset + 4..offset + 8].copy_from_slice(&right.to_le_bytes());
                }
            }

            level.store(
                if paused { 0.0f32 } else { peak }.to_bits(),
                Ordering::Relaxed,
            );

            if !paused {
                data.position.fetch_add(frames as u64, Ordering::Relaxed);
            }

            let chunk = output.chunk_mut();
            *chunk.offset_mut() = 0;
            *chunk.stride_mut() = stride as _;
            *chunk.size_mut() = (stride * frames) as _;
        })
        .register()
        .map_err(|error| Error::Audio(format!("listener: {error}")))?;

    let flags = pw::stream::StreamFlags::AUTOCONNECT
        | pw::stream::StreamFlags::MAP_BUFFERS
        | pw::stream::StreamFlags::RT_PROCESS;

    let initial_rate = requested_rate.load(Ordering::Relaxed).max(1);
    connect_at(&stream, flags, initial_rate)
        .map_err(|error| Error::Audio(format!("connect stream: {error}")))?;
    pcm_connected.store(true, Ordering::Release);
    stream_rate.store(initial_rate, Ordering::Relaxed);

    let timer_stream = stream.clone();
    let timer_native = native_active.clone();
    let timer_connected = pcm_connected.clone();
    let timer_output_epoch = output_epoch.clone();
    let timer_requested = requested_rate.clone();
    let timer_rate = stream_rate.clone();
    let connected_rate = Cell::new(initial_rate);
    let seen_output_epoch = Cell::new(0u64);

    let timer = mainloop.loop_().add_timer(move |_| {
        let active = timer_native.load(Ordering::Relaxed);
        let mut connected = timer_connected.load(Ordering::Relaxed);
        let requested = timer_requested.load(Ordering::Relaxed).max(1);

        // The system default sink may have changed, or the track asked for a
        // different rate: drop the links so the reconnect below renegotiates.
        let epoch = timer_output_epoch.load(Ordering::Relaxed);
        let epoch_changed = epoch != seen_output_epoch.get();
        if epoch_changed {
            seen_output_epoch.set(epoch);
        }
        let rate_changed = connected && requested != connected_rate.get();

        if connected && !active && (epoch_changed || rate_changed) {
            match timer_stream.disconnect() {
                Ok(()) => {
                    connected = false;
                    timer_connected.store(false, Ordering::Release);
                    if rate_changed {
                        tracing::info!(
                            "output rate {} Hz -> {} Hz",
                            connected_rate.get(),
                            requested
                        );
                    } else {
                        tracing::debug!("PCM stream disconnected for output change");
                    }
                }
                Err(error) => {
                    tracing::warn!("PCM stream disconnect: {error}");
                }
            }
        }

        if active && connected {
            match timer_stream.disconnect() {
                Ok(()) => {
                    timer_connected.store(false, Ordering::Release);
                    tracing::debug!("PCM stream disconnected for native DSD");
                }
                Err(error) => {
                    tracing::warn!("PCM stream disconnect: {error}");
                }
            }
        } else if !active && !connected {
            match connect_at(&timer_stream, flags, requested) {
                Ok(()) => {
                    timer_connected.store(true, Ordering::Release);
                    connected_rate.set(requested);
                    timer_rate.store(requested, Ordering::Relaxed);
                }
                Err(error) => {
                    tracing::warn!("PCM stream connect at {requested} Hz: {error}");
                    // Keep the old rate so the decoder does not wait forever
                    // and resamples to what the stream can do.
                    timer_requested.store(connected_rate.get(), Ordering::Relaxed);
                }
            }
        }
    });

    let timer_result = timer.update_timer(
        Some(Duration::from_millis(20)),
        Some(Duration::from_millis(20)),
    );
    if let Err(error) = timer_result.into_result() {
        return Err(Error::Audio(format!("audio timer: {error}")));
    }

    mainloop.run();
    drop(timer);
    drop(_listener);
    Ok(())
}

/// Connects the PCM stream at `rate`. The format pod is rebuilt per connect so
/// a rate change renegotiates instead of resampling inside PipeWire.
fn connect_at(
    stream: &pw::stream::StreamRc,
    flags: pw::stream::StreamFlags,
    rate: u32,
) -> std::result::Result<(), String> {
    let values = format_pod(rate);
    let pod = Pod::from_bytes(&values).ok_or_else(|| "invalid format pod".to_string())?;
    let mut params = [pod];

    stream
        .connect(spa::utils::Direction::Output, None, flags, &mut params)
        .map_err(|error| error.to_string())
}

fn format_pod(rate: u32) -> Vec<u8> {
    let mut audio_info = spa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
    audio_info.set_rate(rate);
    audio_info.set_channels(CHANNELS as u32);

    let mut positions = [0u32; spa::param::audio::MAX_CHANNELS];
    positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    audio_info.set_position(positions);

    spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: audio_info.into(),
        }),
    )
    .map(|(cursor, _)| cursor.into_inner())
    .unwrap_or_default()
}
