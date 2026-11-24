//! Monkey's Audio (`.ape`): header/seek-table parse and frame decode.
//!
//! The seek table is clamped to `total_frames` before `from_parsed`, so a
//! forged count is the interesting input here.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::ape::ApeReader;

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("ape", data);

    if let Ok(mut reader) = ApeReader::open(&path) {
        let _ = reader.duration_ms();
        let _ = reader.seek(u64::MAX);

        for _ in 0..2 {
            match reader.next_pcm() {
                Ok(Some(_)) => {}
                _ => break,
            }
        }
    }

    let _ = std::fs::remove_file(&path);
});
