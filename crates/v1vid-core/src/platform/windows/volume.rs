//! Endpoint volume for bit-perfect playback.
//!
//! `IMMDevice` is not documented as safe to move between apartments, and the
//! player reads the volume from the control thread while IPC handlers write
//! it. This type therefore stores only the endpoint id and opens
//! `IAudioEndpointVolume` inside the caller's MTA on every call.

use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::IMMDevice;
use windows::Win32::System::Com::CLSCTX_ALL;
use windows::core::HSTRING;

use crate::error::{Error, Result};
use crate::platform::windows::audio::{ComApartment, default_device, device_id, enumerator};

#[derive(Clone, Debug)]
pub struct HardwareVolume {
    endpoint_id: String,
}

impl HardwareVolume {
    /// The `card` argument only means something on Linux; Windows always uses
    /// the current default render endpoint.
    pub fn open(_card: u32) -> Option<Self> {
        Self::open_default()
    }

    pub fn open_default() -> Option<Self> {
        let _apartment = ComApartment::initialize().ok()?;
        let enumerator = enumerator().ok()?;
        let device = default_device(&enumerator).ok()?;
        let endpoint_id = device_id(&device).ok()?;
        Some(Self { endpoint_id })
    }

    /// Windows follows the default endpoint; there is no PipeWire sink/card.
    pub fn for_output(_output: &crate::sink::DefaultOutput) -> Option<Self> {
        Self::open_default()
    }

    /// Stable identity of the endpoint this volume belongs to.
    pub fn key(&self) -> &str {
        &self.endpoint_id
    }

    pub fn read(&self) -> Option<f32> {
        let endpoint = Endpoint::open(&self.endpoint_id).ok()?;
        let muted = unsafe { endpoint.volume.GetMute() }.ok()?.as_bool();
        let level = unsafe { endpoint.volume.GetMasterVolumeLevelScalar() }.ok()?;
        Some(if muted { 0.0 } else { level.clamp(0.0, 1.0) })
    }

    pub fn set(&self, volume: f32) -> Result<()> {
        let endpoint = Endpoint::open(&self.endpoint_id)?;
        let volume = volume.clamp(0.0, 1.0);

        unsafe {
            endpoint
                .volume
                .SetMasterVolumeLevelScalar(volume, std::ptr::null())
        }
        .map_err(|error| Error::Audio(format!("endpoint volume: {error}")))?;
        // Keep mute in step with the level, as the ALSA path does with its
        // playback switch: zero is silent, any other value unmutes.
        unsafe { endpoint.volume.SetMute(volume <= 0.0001, std::ptr::null()) }
            .map_err(|error| Error::Audio(format!("endpoint mute: {error}")))?;
        Ok(())
    }
}

/// One endpoint interface and the apartment that must outlive it.
struct Endpoint {
    volume: IAudioEndpointVolume,
    /// Declared after `volume` so the interface is released while COM is still
    /// initialized, not after `CoUninitialize`.
    _apartment: ComApartment,
}

impl Endpoint {
    fn open(endpoint_id: &str) -> Result<Self> {
        let apartment = ComApartment::initialize()?;
        let enumerator = enumerator()?;
        let device = open_device(&enumerator, endpoint_id)?;
        let volume: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }
            .map_err(|error| Error::Audio(format!("IAudioEndpointVolume: {error}")))?;

        Ok(Self {
            volume,
            _apartment: apartment,
        })
    }
}

/// Re-opens the endpoint the volume was captured from. If it disappeared, fall
/// back to the current default so a re-plugged DAC still works.
fn open_device(
    enumerator: &windows::Win32::Media::Audio::IMMDeviceEnumerator,
    endpoint_id: &str,
) -> Result<IMMDevice> {
    let id = HSTRING::from(endpoint_id);

    match unsafe { enumerator.GetDevice(&id) } {
        Ok(device) => Ok(device),
        Err(_) => default_device(enumerator),
    }
}
