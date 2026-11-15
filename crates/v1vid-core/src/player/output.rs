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
use crate::error::{Error, Result};
use crate::model::CrossfeedMode;

use super::cpu::{isolated_cpus, pin_current_thread};
use super::{CHANNELS, SAMPLE_RATE};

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
    crossfeed: Crossfeed,
    crossfeed_mode: Arc<AtomicU8>,
}

pub(super) struct AudioControl {
    pub(super) paused: Arc<AtomicBool>,
    pub(super) volume: Arc<AtomicU32>,
    pub(super) position: Arc<AtomicU64>,
    pub(super) flush_epoch: Arc<AtomicU64>,
    pub(super) flush_ack: Arc<AtomicU64>,
    pub(super) native_active: Arc<AtomicBool>,
    pub(super) pcm_connected: Arc<AtomicBool>,
    pub(super) eq: Arc<EqControl>,
    pub(super) crossfeed: Arc<AtomicU8>,
    pub(super) output_epoch: Arc<AtomicU64>,
}

pub(super) fn run_audio(consumer: rtrb::Consumer<f32>, control: AudioControl) -> Result<()> {
    let AudioControl {
        paused,
        volume,
        position,
        flush_epoch,
        flush_ack,
        native_active,
        pcm_connected,
        eq,
        crossfeed,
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
        crossfeed: Crossfeed::new(),
        crossfeed_mode: crossfeed,
    };

    let process_native = native_active.clone();
    let pin_cpus = isolated_cpus();
    let pinned = AtomicBool::new(false);
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .process(move |stream, data| {
            if !pinned.swap(true, Ordering::Relaxed) && pin_current_thread(&pin_cpus) {
                tracing::info!("audio thread pinned to CPUs {pin_cpus:?}");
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
                return;
            }

            let epoch = data.flush_epoch.load(Ordering::Acquire);
            if epoch != data.seen_epoch {
                while data.consumer.pop().is_ok() {}
                data.eq.reset();
                data.crossfeed.reset();
                data.seen_epoch = epoch;
                data.flush_ack.store(epoch, Ordering::Release);
            }

            let paused = data.paused.load(Ordering::Relaxed);
            let gain = f32::from_bits(data.volume.load(Ordering::Relaxed));
            let eq_enabled = data.eq_control.enabled();
            let crossfeed_mode =
                CrossfeedMode::from_u8(data.crossfeed_mode.load(Ordering::Relaxed));
            data.crossfeed.set_mode(crossfeed_mode);
            let effects_enabled = eq_enabled || crossfeed_mode != CrossfeedMode::Off;
            data.eq_control
                .apply(&mut data.eq, &mut data.seen_eq_version);

            let mut frames = 0usize;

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

                    let offset = frame * stride;
                    slice[offset..offset + 4].copy_from_slice(&left.to_le_bytes());
                    slice[offset + 4..offset + 8].copy_from_slice(&right.to_le_bytes());
                }
            }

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

    let mut audio_info = spa::param::audio::AudioInfoRaw::new();
    audio_info.set_format(spa::param::audio::AudioFormat::F32LE);
    audio_info.set_rate(SAMPLE_RATE);
    audio_info.set_channels(CHANNELS as u32);

    let mut positions = [0u32; spa::param::audio::MAX_CHANNELS];
    positions[0] = spa::sys::SPA_AUDIO_CHANNEL_FL;
    positions[1] = spa::sys::SPA_AUDIO_CHANNEL_FR;
    audio_info.set_position(positions);

    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(
        std::io::Cursor::new(Vec::new()),
        &spa::pod::Value::Object(spa::pod::Object {
            type_: spa::sys::SPA_TYPE_OBJECT_Format,
            id: spa::sys::SPA_PARAM_EnumFormat,
            properties: audio_info.into(),
        }),
    )
    .map_err(|error| Error::Audio(format!("format: {error:?}")))?
    .0
    .into_inner();

    let flags = pw::stream::StreamFlags::AUTOCONNECT
        | pw::stream::StreamFlags::MAP_BUFFERS
        | pw::stream::StreamFlags::RT_PROCESS;

    let pod = Pod::from_bytes(&values).ok_or_else(|| Error::Audio("invalid format pod".into()))?;
    let mut params = [pod];

    stream
        .connect(spa::utils::Direction::Output, None, flags, &mut params)
        .map_err(|error| Error::Audio(format!("connect stream: {error}")))?;
    pcm_connected.store(true, Ordering::Release);

    let timer_stream = stream.clone();
    let timer_native = native_active.clone();
    let timer_connected = pcm_connected.clone();
    let timer_output_epoch = output_epoch.clone();
    let timer_values = values.clone();
    let seen_output_epoch = Cell::new(0u64);
    let timer = mainloop.loop_().add_timer(move |_| {
        let active = timer_native.load(Ordering::Relaxed);
        let mut connected = timer_connected.load(Ordering::Relaxed);

        // The system default sink may have changed. Drop the current links so
        // the reconnect below lets PipeWire autoconnect to the new default.
        let epoch = timer_output_epoch.load(Ordering::Relaxed);
        if epoch != seen_output_epoch.get() {
            seen_output_epoch.set(epoch);

            if connected && !active {
                match timer_stream.disconnect() {
                    Ok(()) => {
                        connected = false;
                        timer_connected.store(false, Ordering::Release);
                        tracing::debug!("PCM stream disconnected for output change");
                    }
                    Err(error) => {
                        tracing::warn!("PCM stream disconnect: {error}");
                    }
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
        } else if !active
            && !connected
            && let Some(pod) = Pod::from_bytes(&timer_values)
        {
            let mut params = [pod];
            if timer_stream
                .connect(spa::utils::Direction::Output, None, flags, &mut params)
                .is_ok()
            {
                timer_connected.store(true, Ordering::Release);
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
