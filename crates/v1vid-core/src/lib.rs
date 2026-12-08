pub mod analysis;
pub mod api;
pub mod config;
pub mod crossfeed;
pub mod cue;
pub mod dac;
pub mod db;
pub mod decode;
pub mod engine;
pub mod eq;
pub mod equal_loudness;
pub mod error;
#[cfg(target_os = "linux")]
#[path = "hardware_volume/linux.rs"]
pub mod hardware_volume;
#[cfg(windows)]
#[path = "hardware_volume/windows.rs"]
pub mod hardware_volume;
#[cfg(not(any(target_os = "linux", windows)))]
#[path = "hardware_volume/stub.rs"]
pub mod hardware_volume;
#[cfg(unix)]
#[path = "ipc/unix.rs"]
pub mod ipc;
#[cfg(not(unix))]
#[path = "ipc/stub.rs"]
pub mod ipc;
pub mod loudness;
pub mod lyrics;
pub mod lyrics_lookup;
pub mod meting;
pub mod model;
pub mod online_lyrics;
pub mod paths;
#[cfg(any(windows, test))]
pub mod platform;
pub mod player;
pub mod replaygain;
pub mod resample;
pub mod scan;
pub mod sink;
pub mod spectrum;
pub mod supervisor;

pub use error::{Error, Result};
