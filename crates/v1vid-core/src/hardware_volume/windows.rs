//! Windows hardware volume: the default endpoint's `IAudioEndpointVolume`.
//!
//! The implementation lives under `platform/windows/volume.rs` with the rest
//! of the COM code; this module keeps the player-facing `HardwareVolume` name.

pub use crate::platform::windows::volume::HardwareVolume;
