//! Windows device enumeration and format conversion.

use windows::Win32::Devices::FunctionDiscovery::{
    PKEY_Device_FriendlyName, PKEY_DeviceInterface_FriendlyName,
};
use windows::Win32::Foundation::{PROPERTYKEY, RPC_E_CHANGED_MODE};
use windows::Win32::Media::Audio::{
    DEVICE_STATE_ACTIVE, IMMDevice, IMMDeviceEnumerator, MMDeviceEnumerator, WAVEFORMATEX,
    WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0, eMultimedia, eRender,
};
use windows::Win32::Media::KernelStreaming::{
    KSDATAFORMAT_SUBTYPE_PCM, SPEAKER_FRONT_LEFT, SPEAKER_FRONT_RIGHT, WAVE_FORMAT_EXTENSIBLE,
};
use windows::Win32::Media::Multimedia::KSDATAFORMAT_SUBTYPE_IEEE_FLOAT;
use windows::Win32::System::Com::StructuredStorage::{PropVariantClear, PropVariantToStringAlloc};
use windows::Win32::System::Com::{
    CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
    CoUninitialize, STGM_READ,
};

use crate::error::{Error, Result};
use crate::platform::format::{PcmFormat, SubFormat};

/// One active render endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Endpoint ID from `IMMDevice::GetId`; stable across friendly-name edits.
    pub id: String,
    /// `PKEY_Device_FriendlyName`, the name shown by Windows.
    pub description: String,
    /// `PKEY_DeviceInterface_FriendlyName`, the adapter name.
    pub interface: Option<String>,
    pub is_default: bool,
}

impl DeviceInfo {
    /// Maps to the preference shape `sink.rs` already persists.
    pub fn preference(&self) -> crate::sink::OutputPreference {
        crate::sink::OutputPreference {
            node_name: self.id.clone(),
            card_name: self.interface.clone(),
            description: self.description.clone(),
        }
    }
}

/// COM apartment guard.
///
/// `RPC_E_CHANGED_MODE` means the thread already joined a different
/// apartment; that is usable, so it must not be balanced with
/// `CoUninitialize`.
pub struct ComApartment {
    uninitialize: bool,
}

impl ComApartment {
    pub fn initialize() -> Result<Self> {
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };

        if result.is_ok() {
            Ok(Self { uninitialize: true })
        } else if result == RPC_E_CHANGED_MODE {
            Ok(Self {
                uninitialize: false,
            })
        } else {
            Err(Error::Audio(format!(
                "CoInitializeEx failed: 0x{:08x}",
                result.0 as u32
            )))
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.uninitialize {
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn enumerator() -> Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map_err(|error| Error::Audio(format!("IMMDeviceEnumerator: {error}")))
}

pub(crate) fn device_id(device: &IMMDevice) -> Result<String> {
    let raw = unsafe { device.GetId() }
        .map_err(|error| Error::Audio(format!("IMMDevice::GetId: {error}")))?;
    let text =
        unsafe { raw.to_string() }.map_err(|error| Error::Audio(format!("endpoint id: {error}")));
    unsafe { CoTaskMemFree(Some(raw.as_ptr() as _)) };
    text
}

fn property_string(device: &IMMDevice, key: &PROPERTYKEY) -> Result<String> {
    let store = unsafe { device.OpenPropertyStore(STGM_READ) }
        .map_err(|error| Error::Audio(format!("OpenPropertyStore: {error}")))?;
    let mut value = unsafe { store.GetValue(key) }
        .map_err(|error| Error::Audio(format!("IPropertyStore::GetValue: {error}")))?;

    let text = unsafe { PropVariantToStringAlloc(&value) }
        .map_err(|error| Error::Audio(format!("PropVariantToStringAlloc: {error}")))
        .and_then(|raw| {
            let text = unsafe { raw.to_string() }
                .map_err(|error| Error::Audio(format!("device property text: {error}")));
            unsafe { CoTaskMemFree(Some(raw.as_ptr() as _)) };
            text
        });

    let _ = unsafe { PropVariantClear(&mut value) };
    text
}

fn device_info(device: &IMMDevice) -> Result<DeviceInfo> {
    let id = device_id(device)?;
    let description =
        property_string(device, &PKEY_Device_FriendlyName).unwrap_or_else(|_| id.clone());
    let interface = property_string(device, &PKEY_DeviceInterface_FriendlyName).ok();

    Ok(DeviceInfo {
        id,
        description,
        interface,
        is_default: false,
    })
}

pub(crate) fn default_device(enumerator: &IMMDeviceEnumerator) -> Result<IMMDevice> {
    unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }
        .map_err(|error| Error::Audio(format!("GetDefaultAudioEndpoint: {error}")))
}

fn default_endpoint_id(enumerator: &IMMDeviceEnumerator) -> Option<String> {
    let device = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) }.ok()?;
    device_id(&device).ok()
}

/// Active render endpoints, in the order Windows returns them.
pub fn list_render_devices() -> Result<Vec<DeviceInfo>> {
    let _apartment = ComApartment::initialize()?;
    let enumerator = enumerator()?;
    render_devices(&enumerator)
}

/// Active render endpoints using an enumerator the caller already owns.
pub(crate) fn render_devices(enumerator: &IMMDeviceEnumerator) -> Result<Vec<DeviceInfo>> {
    let collection = unsafe { enumerator.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE) }
        .map_err(|error| Error::Audio(format!("EnumAudioEndpoints: {error}")))?;
    let default_id = default_endpoint_id(enumerator);
    let count = unsafe { collection.GetCount() }
        .map_err(|error| Error::Audio(format!("IMMDeviceCollection::GetCount: {error}")))?;

    let mut devices = Vec::with_capacity(count as usize);
    for index in 0..count {
        let device = match unsafe { collection.Item(index) } {
            Ok(device) => device,
            Err(error) => {
                tracing::warn!("audio endpoint {index}: {error}");
                continue;
            }
        };
        let mut info = match device_info(&device) {
            Ok(info) => info,
            Err(error) => {
                tracing::warn!("audio endpoint {index}: {error}");
                continue;
            }
        };
        info.is_default = default_id.as_deref() == Some(info.id.as_str());
        devices.push(info);
    }

    Ok(devices)
}

/// The current default render endpoint, if Windows has one.
pub fn default_render_device() -> Result<Option<DeviceInfo>> {
    let _apartment = ComApartment::initialize()?;
    let enumerator = enumerator()?;
    default_device_info(&enumerator)
}

/// The current default render endpoint using an enumerator the caller owns.
pub(crate) fn default_device_info(enumerator: &IMMDeviceEnumerator) -> Result<Option<DeviceInfo>> {
    match unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eMultimedia) } {
        Ok(device) => {
            let mut info = device_info(&device)?;
            info.is_default = true;
            Ok(Some(info))
        }
        Err(_) => Ok(None),
    }
}

/// Converts a negotiated format into the extensible WAVEFORMATEX.
// WASAPI reads `cbSize` bytes past the 18-byte base, so the extensible tail
// (`Samples`, `dwChannelMask`, `SubFormat`) must start exactly at offset 18.
// Callers therefore pass `&whole.Format`, never a copy of `Format` alone.
const _: () = assert!(std::mem::size_of::<WAVEFORMATEX>() == 18);
const _: () = assert!(std::mem::size_of::<WAVEFORMATEXTENSIBLE>() == 40);

pub fn wave_format(format: PcmFormat) -> WAVEFORMATEXTENSIBLE {
    WAVEFORMATEXTENSIBLE {
        Format: WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
            nChannels: format.channels,
            nSamplesPerSec: format.rate,
            nAvgBytesPerSec: format.avg_bytes_per_sec(),
            nBlockAlign: format.block_align(),
            wBitsPerSample: format.container_bits(),
            cbSize: (std::mem::size_of::<WAVEFORMATEXTENSIBLE>()
                - std::mem::size_of::<WAVEFORMATEX>()) as u16,
        },
        Samples: WAVEFORMATEXTENSIBLE_0 {
            wValidBitsPerSample: format.valid_bits(),
        },
        dwChannelMask: SPEAKER_FRONT_LEFT | SPEAKER_FRONT_RIGHT,
        SubFormat: match format.sub_format() {
            SubFormat::IeeeFloat => KSDATAFORMAT_SUBTYPE_IEEE_FLOAT,
            SubFormat::Pcm => KSDATAFORMAT_SUBTYPE_PCM,
        },
    }
}
