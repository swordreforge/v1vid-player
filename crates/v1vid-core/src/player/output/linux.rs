//! PipeWire PCM output: stream setup, audio callback and DSP application.

use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use pipewire as pw;
use pipewire::properties::properties;
use pipewire::spa;
use pipewire::spa::pod::Pod;

use crate::error::{Error, Result};

use crate::player::CHANNELS;
use crate::player::cpu::{isolated_cpus, pin_current_thread};
use crate::player::output::process::{AudioControl, Processor};

struct OutputData {
    processor: Processor,
    native_active: Arc<AtomicBool>,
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
    let processor = Processor::new(consumer, &control);
    let AudioControl {
        native_active,
        pcm_connected,
        requested_rate,
        stream_rate,
        output_epoch,
        ..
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
            // Identify this process's own stream: the native path has to know
            // whether *its* PCM stream is still running, and node names are
            // shared by every v1vid instance on the machine.
            "application.name" => "v1vid",
            "application.process.id" => std::process::id().to_string(),
        },
    )
    .map_err(|error| Error::Audio(format!("stream: {error}")))?;

    let data = OutputData {
        processor,
        native_active: native_active.clone(),
    };

    let pin_cpus = isolated_cpus();
    let pinned = AtomicBool::new(false);
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .process(move |stream, data| {
            if !pinned.swap(true, Ordering::Relaxed) {
                enable_flush_to_zero();
                if pin_current_thread(pin_cpus) {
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

            if data.native_active.load(Ordering::Relaxed) {
                let length = output.data().map(|slice| slice.len()).unwrap_or(0);
                if let Some(slice) = output.data() {
                    slice.fill(0);
                }
                data.processor.native_silence();
                let chunk = output.chunk_mut();
                *chunk.offset_mut() = 0;
                *chunk.stride_mut() = stride as _;
                *chunk.size_mut() = length as _;
                return;
            }

            let frames = output.data().map(|slice| slice.len() / stride).unwrap_or(0);
            if let Some(slice) = output.data() {
                let mut chunks = slice.chunks_exact_mut(stride);
                data.processor.process(frames, |_, left, right| {
                    if let Some(chunk) = chunks.next() {
                        chunk[..4].copy_from_slice(&left.to_le_bytes());
                        chunk[4..8].copy_from_slice(&right.to_le_bytes());
                    }
                });
            } else {
                data.processor.process(0, |_, _, _| {});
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
