//! Shorten (`.shn`): header/command driver, block predictor and scanner parse.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::shn::ShnReader;

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("shn", data);

    if let Ok(mut reader) = ShnReader::open(&path) {
        let _ = reader.duration_ms();
        let _ = reader.seek(0);
        let _ = reader.seek(u64::MAX);

        for _ in 0..4 {
            match reader.next_pcm() {
                Ok(Some(_)) => {}
                _ => break,
            }
        }
    }

    let _ = v1vid_core::scan::read_track(&path, v1vid_core::scan::ScanOptions::default());
    let _ = std::fs::remove_file(&path);
});
