pub mod album;
#[cfg(target_os = "linux")]
mod alsa_log;
pub mod amll;
pub mod analysis;
pub mod api;
pub mod audio_test;
pub mod config;
pub mod cue;
pub mod dac;
pub mod db;
pub mod decode;
mod downmix;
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
pub mod ipc;
pub mod loudness;
pub mod lyrics;
pub mod lyrics_lookup;
pub mod metadata;
pub mod meting;
pub mod model;
pub mod online_lyrics;
pub mod organize;
mod parallel;
pub mod paths;
#[cfg(any(windows, test))]
pub mod platform;
pub mod player;
pub mod references;
pub mod replaygain;
pub mod resample;
pub mod scan;
mod simd;
pub mod sink;
pub mod slim;
pub mod spatial;
pub mod spectrum;
pub mod supervisor;
pub mod variant;
pub mod vocal;

pub use error::{Error, Result};
