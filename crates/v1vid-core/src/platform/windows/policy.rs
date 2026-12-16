//! Optional default-endpoint claim through the undocumented `IPolicyConfig`.
//!
//! Windows has no public API for changing the system default output. The
//! interface has been stable since Vista but is not contractual, so the
//! monitor probes it once and falls back to following the system default when
//! it is missing.

#![allow(non_snake_case)]

use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::{ERole, WAVEFORMATEX, eMultimedia};
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CLSCTX_ALL, CoCreateInstance};
use windows::core::{GUID, HRESULT, HSTRING, IUnknown, IUnknown_Vtbl, PCWSTR};

use crate::error::{Error, Result};

use crate::platform::windows::audio::ComApartment;

/// `CPolicyConfigClient`; the Vista+ implementation of `IPolicyConfig`.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// The undocumented interface. Only `SetDefaultEndpoint` is called, but every
/// slot before it has to be declared to keep the vtable offsets right.
#[windows::core::interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    unsafe fn GetMixFormat(&self, device_id: PCWSTR, format: *mut *mut WAVEFORMATEX) -> HRESULT;
    unsafe fn GetDeviceFormat(
        &self,
        device_id: PCWSTR,
        default: i32,
        format: *mut *mut WAVEFORMATEX,
    ) -> HRESULT;
    unsafe fn ResetDeviceFormat(&self, device_id: PCWSTR) -> HRESULT;
    unsafe fn SetDeviceFormat(
        &self,
        device_id: PCWSTR,
        endpoint: *const WAVEFORMATEX,
        mix: *const WAVEFORMATEX,
    ) -> HRESULT;
    unsafe fn GetProcessingPeriod(
        &self,
        device_id: PCWSTR,
        default: i32,
        default_period: *mut i64,
        minimum_period: *mut i64,
    ) -> HRESULT;
    unsafe fn SetProcessingPeriod(&self, device_id: PCWSTR, period: *const i64) -> HRESULT;
    unsafe fn GetShareMode(&self, device_id: PCWSTR, mode: *mut core::ffi::c_void) -> HRESULT;
    unsafe fn SetShareMode(&self, device_id: PCWSTR, mode: *const core::ffi::c_void) -> HRESULT;
    unsafe fn GetPropertyValue(
        &self,
        device_id: PCWSTR,
        key: *const PROPERTYKEY,
        value: *mut PROPVARIANT,
    ) -> HRESULT;
    unsafe fn SetPropertyValue(
        &self,
        device_id: PCWSTR,
        key: *const PROPERTYKEY,
        value: *const PROPVARIANT,
    ) -> HRESULT;
    unsafe fn SetDefaultEndpoint(&self, device_id: PCWSTR, role: ERole) -> HRESULT;
    unsafe fn SetEndpointVisibility(&self, device_id: PCWSTR, visible: i32) -> HRESULT;
}

/// Whether `IPolicyConfig` can be created in this process. Checked once by the
/// monitor so a missing interface does not turn into a claim attempt every
/// retry interval.
pub(crate) fn available() -> bool {
    let _apartment = match ComApartment::initialize() {
        Ok(apartment) => apartment,
        Err(_) => return false,
    };
    let config: windows::core::Result<IPolicyConfig> =
        unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) };
    config.is_ok()
}
/// Makes `device_id` the default for the multimedia role.
pub(crate) fn set_default_endpoint(device_id: &str) -> Result<()> {
    let _apartment = ComApartment::initialize()?;
    let config: IPolicyConfig =
        unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
            .map_err(|error| Error::Audio(format!("IPolicyConfig: {error}")))?;
    let id = HSTRING::from(device_id);

    let result = unsafe { config.SetDefaultEndpoint(PCWSTR(id.as_ptr()), eMultimedia) };
    result
        .ok()
        .map_err(|error| Error::Audio(format!("SetDefaultEndpoint: {error}")))
}
