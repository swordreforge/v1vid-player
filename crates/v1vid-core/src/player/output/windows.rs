//! WASAPI output: shared `fixed48` and exclusive `follow`.
//!
//! `fixed48` keeps a shared-mode client at 48 kHz f32 and lets the audio
//! engine convert. `follow` probes exclusive-mode formats at the track rate,
//! so WASAPI does not resample; a rejected format falls back to shared 48 kHz
//! and reports why in the player state. `bitperfect` and DoP come later.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_EXCLUSIVE, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient, IMMDevice, IMMDeviceEnumerator,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::error::{Error, Result};
use crate::model::AudioMode;
use crate::platform::format::{
    PcmFormat, SHARED_RATE, dop_pcm_candidates, exclusive_candidates, follow_candidates,
    is_dop_rate, shared_format, write_stereo_frame,
};
use crate::platform::windows::audio::{ComApartment, default_device, enumerator, wave_format};

use crate::player::output::process::{AudioControl, Processor};

/// Buffer duration in 100 ns units: 100 ms. The decoder ring is still the
/// multi-second buffer; this only covers the engine's callback.
const SHARED_BUFFER_HNS: i64 = 1_000_000;

/// Poll interval for rate/mode changes while the event stream is idle.
const TIMER_MS: u32 = 20;

/// Close the event on every exit path.
struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Engine mode this backend can open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamMode {
    Shared,
    Follow,
    Bitperfect,
    Dop,
}

impl StreamMode {
    fn from_audio_mode(mode: AudioMode) -> Self {
        match mode {
            AudioMode::Fixed48 => Self::Shared,
            AudioMode::Follow => Self::Follow,
            AudioMode::Bitperfect => Self::Bitperfect,
        }
    }
}

/// One initialized Wasapi client plus the format it was opened with.
struct Stream {
    client: IAudioClient,
    render: IAudioRenderClient,
    format: PcmFormat,
    buffer_frames: u32,
    /// Engine mode this client was opened for. A shared fallback keeps
    /// `Follow` here so the loop does not immediately retry exclusive mode.
    desired_mode: StreamMode,
    /// Engine rate this client was opened for. A fallback rewrites it to the
    /// shared rate, matching the value the audio thread writes back.
    desired_rate: u32,
    /// Source bit depth this client was opened for. Only bit-perfect compares
    /// it, because only its format is chosen from the source width.
    desired_bits: u8,
}

impl Stream {
    fn stop(&self) {
        let _ = unsafe { self.client.Stop() };
    }
}

/// Engine-side values the stream opener needs. They are atomics owned by the
/// player thread, not snapshots.
struct EngineState<'a> {
    audio_mode: &'a Arc<AtomicU8>,
    dop_active: &'a Arc<AtomicBool>,
    requested_rate: &'a Arc<AtomicU32>,
    stream_rate: &'a Arc<AtomicU32>,
    source_bits: &'a Arc<AtomicU8>,
    backend_note: &'a Arc<Mutex<Option<String>>>,
    /// Set on a successful exclusive open, cleared on a shared fallback.
    exclusive_active: &'a Arc<AtomicBool>,
}

pub(crate) fn run_audio(consumer: rtrb::Consumer<f32>, control: AudioControl) -> Result<()> {
    let mut processor = Processor::new(consumer, &control);
    let AudioControl {
        native_active,
        pcm_connected,
        requested_rate,
        stream_rate,
        source_bits,
        audio_mode,
        dop_active,
        backend_note,
        format_epoch,
        format_ack,
        output_epoch,
        exclusive_active,
        ..
    } = control;

    let engine = EngineState {
        audio_mode: &audio_mode,
        dop_active: &dop_active,
        requested_rate: &requested_rate,
        stream_rate: &stream_rate,
        source_bits: &source_bits,
        backend_note: &backend_note,
        exclusive_active: &exclusive_active,
    };

    let _apartment = ComApartment::initialize()?;
    let enumerator = enumerator()?;
    let mut device = loop {
        match default_device(&enumerator) {
            Ok(device) => break device,
            Err(error) => {
                tracing::warn!("default output: {error}");
                thread::sleep(Duration::from_millis(200));
            }
        }
    };
    let event = unsafe { CreateEventW(None, false, false, None) }
        .map_err(|error| Error::Audio(format!("CreateEventW: {error}")))?;
    let _event = EventHandle(event);

    let mut seen_format_epoch = format_epoch.load(Ordering::Acquire);
    let mut seen_output_epoch = output_epoch.load(Ordering::Relaxed);

    let mut stream = match open_from_engine(&device, &engine, event) {
        Ok(stream) => match start_stream(
            &mut processor,
            &stream,
            &native_active,
            &pcm_connected,
            &stream_rate,
        ) {
            Ok(()) => stream,
            Err(error) => {
                tracing::warn!("audio output start: {error}");
                note_failure(&backend_note, &error);
                reopen(
                    &mut device,
                    &enumerator,
                    &engine,
                    event,
                    &mut processor,
                    &native_active,
                    &pcm_connected,
                )
            }
        },
        Err(error) => {
            tracing::warn!("audio output: {error}");
            note_failure(&backend_note, &error);
            reopen(
                &mut device,
                &enumerator,
                &engine,
                event,
                &mut processor,
                &native_active,
                &pcm_connected,
            )
        }
    };

    format_ack.store(seen_format_epoch, Ordering::Release);

    let result = loop {
        let wait = unsafe { WaitForSingleObject(event, TIMER_MS) };
        if wait != WAIT_OBJECT_0 && wait != WAIT_TIMEOUT {
            break Err(Error::Audio(format!(
                "WaitForSingleObject returned {wait:?}"
            )));
        }

        let mode = AudioMode::from_u8(audio_mode.load(Ordering::Relaxed));
        let requested = requested_rate.load(Ordering::Relaxed).max(1);
        let mut device_changed = false;
        let output_epoch_now = output_epoch.load(Ordering::Relaxed);
        if output_epoch_now != seen_output_epoch {
            seen_output_epoch = output_epoch_now;
            match default_device(&enumerator) {
                Ok(next) => {
                    device = next;
                    device_changed = true;
                }
                Err(error) => tracing::warn!("default output: {error}"),
            }
        }
        let dop = dop_active.load(Ordering::Acquire) && is_dop_rate(requested);
        let desired = if dop {
            StreamMode::Dop
        } else {
            StreamMode::from_audio_mode(mode)
        };
        let desired_rate = if desired == StreamMode::Shared {
            SHARED_RATE
        } else {
            requested
        };
        let desired_bits = if desired == StreamMode::Bitperfect {
            source_bits.load(Ordering::Acquire).clamp(1, 32)
        } else {
            0
        };
        let epoch = format_epoch.load(Ordering::Acquire);

        if device_changed
            || epoch != seen_format_epoch
            || stream.desired_mode != desired
            || stream.desired_rate != desired_rate
            || stream.desired_bits != desired_bits
        {
            pcm_connected.store(false, Ordering::Release);
            stream.stop();
            match open_from_engine(&device, &engine, event) {
                Ok(next) => stream = next,
                Err(error) => {
                    tracing::warn!("audio output rebuild: {error}");
                    stream = reopen(
                        &mut device,
                        &enumerator,
                        &engine,
                        event,
                        &mut processor,
                        &native_active,
                        &pcm_connected,
                    );
                    seen_format_epoch = epoch;
                    format_ack.store(epoch, Ordering::Release);
                    continue;
                }
            }
            if let Err(error) = start_stream(
                &mut processor,
                &stream,
                &native_active,
                &pcm_connected,
                &stream_rate,
            ) {
                tracing::warn!("audio output start: {error}");
                stream = reopen(
                    &mut device,
                    &enumerator,
                    &engine,
                    event,
                    &mut processor,
                    &native_active,
                    &pcm_connected,
                );
            }
            seen_format_epoch = epoch;
            format_ack.store(epoch, Ordering::Release);
            continue;
        }

        if wait == WAIT_TIMEOUT {
            continue;
        }

        let padding = match unsafe { stream.client.GetCurrentPadding() } {
            Ok(padding) => padding,
            Err(error) => {
                tracing::warn!("audio output lost: {error}");
                pcm_connected.store(false, Ordering::Release);
                stream.stop();
                stream = reopen(
                    &mut device,
                    &enumerator,
                    &engine,
                    event,
                    &mut processor,
                    &native_active,
                    &pcm_connected,
                );
                continue;
            }
        };
        let available = stream.buffer_frames.saturating_sub(padding);
        if available == 0 {
            continue;
        }

        if let Err(error) = fill(
            &mut processor,
            &stream.render,
            stream.format,
            available,
            native_active.load(Ordering::Relaxed),
        ) {
            tracing::warn!("audio output lost: {error}");
            pcm_connected.store(false, Ordering::Release);
            stream.stop();
            stream = reopen(
                &mut device,
                &enumerator,
                &engine,
                event,
                &mut processor,
                &native_active,
                &pcm_connected,
            );
            continue;
        }
    };

    pcm_connected.store(false, Ordering::Release);
    stream.stop();
    if let Err(error) = &result {
        note_failure(&backend_note, error);
    }
    result
}

/// Re-acquires the default endpoint and opens a fresh stream. Device removal
/// and invalidation must not kill the audio thread: the monitor pauses the
/// player and shows a notice, and playback can resume once the endpoint is
/// back.
fn reopen(
    device: &mut IMMDevice,
    enumerator: &IMMDeviceEnumerator,
    engine: &EngineState<'_>,
    event: HANDLE,
    processor: &mut Processor,
    native_active: &Arc<AtomicBool>,
    pcm_connected: &Arc<AtomicBool>,
) -> Stream {
    let mut failures = 0u32;
    let mut delay = Duration::from_millis(200);

    loop {
        // A failed attempt leaves no exclusive stream behind, so the status
        // must stop claiming bit-perfect until one opens again.
        engine.exclusive_active.store(false, Ordering::Release);

        if let Ok(next) = default_device(enumerator) {
            *device = next;
        }

        let error = match open_from_engine(device, engine, event) {
            Ok(stream) => {
                match start_stream(
                    processor,
                    &stream,
                    native_active,
                    pcm_connected,
                    engine.stream_rate,
                ) {
                    Ok(()) => return stream,
                    Err(error) => error,
                }
            }
            Err(error) => error,
        };

        failures += 1;
        if failures <= 3 || failures.is_multiple_of(30) {
            tracing::warn!("audio output reopen ({failures}): {error}");
        }
        thread::sleep(delay);
        delay = delay.saturating_mul(2).min(Duration::from_secs(2));
    }
}

/// Puts a backend failure where `Player::state` merges it into the visible
/// notice. The audio thread has no route to the player state itself.
fn note_failure(slot: &Arc<Mutex<Option<String>>>, error: &Error) {
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(format!("音频输出不可用：{error}"));
    }
}

/// Opens the stream the engine currently asks for and reports why a fallback
/// happened. A `follow` rejection rewrites `requested_rate` so the decoder
/// resamples instead of waiting for a rate the endpoint never reaches.
fn open_from_engine(device: &IMMDevice, engine: &EngineState<'_>, event: HANDLE) -> Result<Stream> {
    let mode = AudioMode::from_u8(engine.audio_mode.load(Ordering::Relaxed));
    let requested = engine.requested_rate.load(Ordering::Relaxed).max(1);
    let dop = engine.dop_active.load(Ordering::Acquire) && is_dop_rate(requested);
    let desired = if dop {
        StreamMode::Dop
    } else {
        StreamMode::from_audio_mode(mode)
    };
    let bits = if desired == StreamMode::Bitperfect {
        u32::from(engine.source_bits.load(Ordering::Acquire).clamp(1, 32))
    } else {
        0
    };
    let (stream, note) = match open_stream(device, desired, requested, bits, event) {
        Ok(opened) => opened,
        Err(error) => {
            note_failure(engine.backend_note, &error);
            return Err(error);
        }
    };
    // A shared fallback keeps the DSP bypass but is not bit-exact, so the
    // status must not keep claiming bit-perfect.
    engine.exclusive_active.store(
        desired != StreamMode::Shared && note.is_none(),
        Ordering::Release,
    );

    if desired == StreamMode::Dop {
        if note.is_some() {
            // The endpoint rejected DoP; the decoder must stay on FIR PCM.
            engine.dop_active.store(false, Ordering::Release);
            engine.requested_rate.store(SHARED_RATE, Ordering::Relaxed);
            engine.stream_rate.store(SHARED_RATE, Ordering::Relaxed);
        }
        if let Ok(mut slot) = engine.backend_note.lock() {
            *slot = Some(
                note.unwrap_or_else(|| "DoP 已启用：DAC 需支持 DoP，否则可能输出噪声".to_string()),
            );
        }
        return Ok(stream);
    }

    if note.is_some() {
        engine.requested_rate.store(SHARED_RATE, Ordering::Relaxed);
        engine.stream_rate.store(SHARED_RATE, Ordering::Relaxed);
    }
    if let Ok(mut slot) = engine.backend_note.lock() {
        *slot = note;
    }

    Ok(stream)
}

fn open_stream(
    device: &IMMDevice,
    mode: StreamMode,
    rate: u32,
    bits: u32,
    event: HANDLE,
) -> Result<(Stream, Option<String>)> {
    if mode == StreamMode::Shared {
        return Ok((open_client(device, shared_format(), event)?, None));
    }

    let (candidates, fallback_note) = match mode {
        StreamMode::Bitperfect => (
            exclusive_candidates(rate, bits as u16),
            format!("设备不支持独占 {rate} Hz，已回退到共享 48 kHz（非 bit-perfect）"),
        ),
        StreamMode::Dop => (
            dop_pcm_candidates(rate),
            format!("DoP 在 {rate} Hz 不可用，已回退 PCM（共享 48 kHz）"),
        ),
        _ => (
            follow_candidates(rate),
            format!("设备不支持独占 {rate} Hz，已回退到共享 48 kHz"),
        ),
    };

    match open_exclusive(device, candidates, rate, mode, bits, event) {
        Ok(stream) => {
            tracing::info!("WASAPI exclusive output at {rate} Hz ({mode:?})");
            Ok((stream, None))
        }
        Err(reason) => {
            tracing::warn!("exclusive {mode:?} at {rate} Hz unavailable: {reason}");
            let mut stream = open_client(device, shared_format(), event)?;
            stream.desired_mode = mode;
            stream.desired_rate = SHARED_RATE;
            stream.desired_bits = if mode == StreamMode::Bitperfect {
                bits as u8
            } else {
                0
            };
            Ok((stream, Some(fallback_note)))
        }
    }
}

/// Probes every candidate in order and keeps the first one that both
/// `IsFormatSupported` and `Initialize` accept.
fn open_exclusive(
    device: &IMMDevice,
    candidates: Vec<PcmFormat>,
    rate: u32,
    mode: StreamMode,
    bits: u32,
    event: HANDLE,
) -> std::result::Result<Stream, String> {
    let mut reasons = Vec::new();

    for format in candidates {
        let client: IAudioClient = match unsafe { device.Activate(CLSCTX_ALL, None) } {
            Ok(client) => client,
            Err(error) => return Err(format!("IAudioClient: {error}")),
        };
        let wave = wave_format(format);
        // `cbSize` tells WASAPI to read the extensible tail after the base
        // struct, so this has to point at the whole `WAVEFORMATEXTENSIBLE`.
        // Copying the 18-byte `Format` field would leave `Samples`,
        // `dwChannelMask` and `SubFormat` as stack garbage and make every
        // probe fail with `AUDCLNT_E_UNSUPPORTED_FORMAT`.
        let supported =
            unsafe { client.IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, &wave.Format, None) };
        if !supported.is_ok() {
            reasons.push(format!("{format:?}: 0x{:08x}", supported.0 as u32));
            continue;
        }

        match initialize_exclusive(client, format, rate, mode, bits, event) {
            Ok(stream) => return Ok(stream),
            Err(error) => reasons.push(format!("{format:?}: {error}")),
        }
    }

    Err(reasons.join("; "))
}

fn initialize_exclusive(
    client: IAudioClient,
    format: PcmFormat,
    rate: u32,
    mode: StreamMode,
    bits: u32,
    event: HANDLE,
) -> Result<Stream> {
    let mut default_period = 0i64;
    unsafe { client.GetDevicePeriod(Some(&mut default_period), None) }
        .map_err(|error| Error::Audio(format!("GetDevicePeriod: {error}")))?;

    let wave = wave_format(format);
    // See `open_exclusive`: pass the full extensible struct, not a copy of
    // its 18-byte base.
    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_EXCLUSIVE,
            AUDCLNT_STREAMFLAGS_EVENTCALLBACK,
            default_period.saturating_mul(4).max(1),
            0,
            &wave.Format,
            None,
        )
    }
    .map_err(|error| Error::Audio(format!("Initialize: {error}")))?;

    let buffer_frames = unsafe { client.GetBufferSize() }
        .map_err(|error| Error::Audio(format!("GetBufferSize: {error}")))?;
    unsafe { client.SetEventHandle(event) }
        .map_err(|error| Error::Audio(format!("SetEventHandle: {error}")))?;
    let render: IAudioRenderClient = unsafe { client.GetService() }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient: {error}")))?;

    Ok(Stream {
        client,
        render,
        format,
        buffer_frames,
        desired_mode: mode,
        desired_rate: rate,
        desired_bits: if mode == StreamMode::Bitperfect {
            bits as u8
        } else {
            0
        },
    })
}

/// Opens a shared client. `fixed48` and the `follow` fallback share this path;
/// the only difference is what the caller records as the desired mode.
fn open_client(device: &IMMDevice, format: PcmFormat, event: HANDLE) -> Result<Stream> {
    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|error| Error::Audio(format!("IAudioClient: {error}")))?;
    let wave = wave_format(format);

    // See `open_exclusive`: pass the full extensible struct, not a copy of
    // its 18-byte base.
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            SHARED_BUFFER_HNS,
            0,
            &wave.Format,
            None,
        )
    }
    .map_err(|error| Error::Audio(format!("IAudioClient::Initialize: {error}")))?;

    let buffer_frames = unsafe { client.GetBufferSize() }
        .map_err(|error| Error::Audio(format!("GetBufferSize: {error}")))?;
    unsafe { client.SetEventHandle(event) }
        .map_err(|error| Error::Audio(format!("SetEventHandle: {error}")))?;
    let render: IAudioRenderClient = unsafe { client.GetService() }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient: {error}")))?;

    Ok(Stream {
        client,
        render,
        format,
        buffer_frames,
        desired_mode: StreamMode::Shared,
        desired_rate: format.rate,
        desired_bits: 0,
    })
}

fn start_stream(
    processor: &mut Processor,
    stream: &Stream,
    native_active: &Arc<AtomicBool>,
    pcm_connected: &Arc<AtomicBool>,
    stream_rate: &Arc<AtomicU32>,
) -> Result<()> {
    stream_rate.store(stream.format.rate, Ordering::Relaxed);

    // Fill one buffer before Start so the first event does not underrun.
    let padding = unsafe { stream.client.GetCurrentPadding() }
        .map_err(|error| Error::Audio(format!("GetCurrentPadding: {error}")))?;
    let available = stream.buffer_frames.saturating_sub(padding);
    fill(
        processor,
        &stream.render,
        stream.format,
        available,
        native_active.load(Ordering::Relaxed),
    )?;

    unsafe { stream.client.Start() }
        .map_err(|error| Error::Audio(format!("IAudioClient::Start: {error}")))?;
    pcm_connected.store(true, Ordering::Release);
    Ok(())
}

fn fill(
    processor: &mut Processor,
    render: &IAudioRenderClient,
    format: PcmFormat,
    frames: u32,
    native: bool,
) -> Result<()> {
    if frames == 0 {
        return Ok(());
    }

    let data = unsafe { render.GetBuffer(frames) }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient::GetBuffer: {error}")))?;

    let stride = format.block_align() as usize;
    let bytes = unsafe { std::slice::from_raw_parts_mut(data, frames as usize * stride) };

    if native {
        bytes.fill(0);
        processor.native_silence();
    } else {
        let mut chunks = bytes.chunks_exact_mut(stride);
        processor.process(frames as usize, |_, left, right| {
            if let Some(chunk) = chunks.next() {
                write_stereo_frame(format, chunk, left, right);
            }
        });
    }

    unsafe { render.ReleaseBuffer(frames, 0) }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient::ReleaseBuffer: {error}")))
}
