//! WASAPI shared-mode output.
//!
//! P3a: one shared-mode client at the fixed 48 kHz f32 format. The engine
//! converts to the endpoint mix format with `AUTOCONVERTPCM`, so the DSP chain
//! and the ring stay unchanged. Exclusive mode, bit-perfect and DoP come later.

use std::sync::atomic::Ordering;

use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::Media::Audio::{
    AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM,
    AUDCLNT_STREAMFLAGS_EVENTCALLBACK, AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, IAudioClient,
    IAudioRenderClient,
};
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject};

use crate::error::{Error, Result};
use crate::model::AudioMode;
use crate::platform::format::shared_format;
use crate::platform::windows::audio::{ComApartment, default_device, enumerator, wave_format};

use super::process::{AudioControl, Processor};

/// Buffer duration in 100 ns units: 100 ms. The decoder ring is still the
/// multi-second buffer; this only covers the engine's callback.
const BUFFER_HNS: i64 = 1_000_000;

/// Close the event on every exit path.
struct EventHandle(HANDLE);

impl Drop for EventHandle {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub(crate) fn run_audio(consumer: rtrb::Consumer<f32>, control: AudioControl) -> Result<()> {
    let mut processor = Processor::new(consumer, &control);
    let native_active = control.native_active.clone();
    let pcm_connected = control.pcm_connected.clone();
    let stream_rate = control.stream_rate.clone();

    // P3a only implements the default fixed48 path. Claiming follow or
    // bit-perfect in shared mode would silently resample and process.
    let mode = AudioMode::from_u8(control.audio_mode.load(Ordering::Relaxed));
    if mode != AudioMode::Fixed48 {
        return Err(Error::Audio(
            "Windows output currently supports only fixed48; follow/bitperfect land with exclusive mode"
                .into(),
        ));
    }

    let _apartment = ComApartment::initialize()?;
    let enumerator = enumerator()?;
    let device = default_device(&enumerator)?;

    let client: IAudioClient = unsafe { device.Activate(CLSCTX_ALL, None) }
        .map_err(|error| Error::Audio(format!("IAudioClient: {error}")))?;

    let format = shared_format();
    let wave = wave_format(format);
    let wave_format = wave.Format;
    let flags = AUDCLNT_STREAMFLAGS_EVENTCALLBACK
        | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
        | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

    unsafe {
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            flags,
            BUFFER_HNS,
            0,
            &wave_format,
            None,
        )
    }
    .map_err(|error| Error::Audio(format!("IAudioClient::Initialize: {error}")))?;

    let buffer_frames = unsafe { client.GetBufferSize() }
        .map_err(|error| Error::Audio(format!("GetBufferSize: {error}")))?;
    let event = unsafe { CreateEventW(None, false, false, None) }
        .map_err(|error| Error::Audio(format!("CreateEventW: {error}")))?;
    let _event = EventHandle(event);
    unsafe { client.SetEventHandle(event) }
        .map_err(|error| Error::Audio(format!("SetEventHandle: {error}")))?;

    let render: IAudioRenderClient = unsafe { client.GetService() }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient: {error}")))?;

    stream_rate.store(format.rate, Ordering::Relaxed);

    // Fill one buffer before Start so the first event does not underrun.
    let padding = unsafe { client.GetCurrentPadding() }
        .map_err(|error| Error::Audio(format!("GetCurrentPadding: {error}")))?;
    let available = buffer_frames.saturating_sub(padding);
    fill(
        &mut processor,
        &render,
        available,
        native_active.load(Ordering::Relaxed),
    )?;

    unsafe { client.Start() }
        .map_err(|error| Error::Audio(format!("IAudioClient::Start: {error}")))?;
    pcm_connected.store(true, Ordering::Release);

    let result = loop {
        let wait = unsafe { WaitForSingleObject(event, 2_000) };

        if wait == WAIT_TIMEOUT {
            continue;
        }
        if wait != WAIT_OBJECT_0 {
            break Err(Error::Audio(format!(
                "WaitForSingleObject returned {wait:?}"
            )));
        }

        let padding = match unsafe { client.GetCurrentPadding() } {
            Ok(padding) => padding,
            Err(error) => {
                break Err(Error::Audio(format!("GetCurrentPadding: {error}")));
            }
        };
        let available = buffer_frames.saturating_sub(padding);
        if available == 0 {
            continue;
        }

        if let Err(error) = fill(
            &mut processor,
            &render,
            available,
            native_active.load(Ordering::Relaxed),
        ) {
            break Err(error);
        }
    };

    pcm_connected.store(false, Ordering::Release);
    let _ = unsafe { client.Stop() };
    result
}

fn fill(
    processor: &mut Processor,
    render: &IAudioRenderClient,
    frames: u32,
    native: bool,
) -> Result<()> {
    if frames == 0 {
        return Ok(());
    }

    let data = unsafe { render.GetBuffer(frames) }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient::GetBuffer: {error}")))?;

    // The client was initialized as f32 stereo, so WASAPI hands back a
    // sample-aligned buffer of `frames * 2` floats.
    let samples = frames as usize * 2;
    let out = unsafe { std::slice::from_raw_parts_mut(data.cast::<f32>(), samples) };

    if native {
        out.fill(0.0);
        processor.native_silence();
    } else {
        processor.process(frames as usize, |frame, left, right| {
            out[frame * 2] = left;
            out[frame * 2 + 1] = right;
        });
    }

    unsafe { render.ReleaseBuffer(frames, 0) }
        .map_err(|error| Error::Audio(format!("IAudioRenderClient::ReleaseBuffer: {error}")))
}
