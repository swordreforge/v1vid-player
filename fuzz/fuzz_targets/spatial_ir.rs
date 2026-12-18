//! WAV/AIFF impulse-response loader: hostile RIFF/FORM headers and packet data.
//!
//! The loader delegates decoding to Symphonia but adds its own channel/rate/
//! width checks and bounded frame accounting for FIR room correction, so the
//! whole entry point is exercised on arbitrary bytes. Both extensions are fed
//! the same input so the WAV and AIFF demuxer paths stay covered.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    for extension in ["wav", "aiff"] {
        let path = common::write_temp(extension, data);
        let _ = v1vid_core::spatial::inspect_ir(&path);
        let _ = std::fs::remove_file(&path);
    }
});
