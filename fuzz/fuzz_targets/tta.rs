//! True Audio (`.tta`): TTA1 header/seek-table walk, per-frame decode and
//! scanner header/tag parsing.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::tta::TtaReader;

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("tta", data);

    if let Ok(mut reader) = TtaReader::open(&path) {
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
