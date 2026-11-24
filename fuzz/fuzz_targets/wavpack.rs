//! WavPack (`.wv`): block-header scan, index build and per-block decode.
//!
//! `audio_region_end` walks headers under the control of `ck_size`, so this
//! target is mainly about that walk terminating and staying inside the file.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::wavpack::WavpackReader;

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("wv", data);

    if let Ok(mut reader) = WavpackReader::open(&path) {
        let _ = reader.duration_ms();
        let _ = reader.seek(0);

        for _ in 0..4 {
            match reader.next_pcm() {
                Ok(Some(_)) => {}
                _ => break,
            }
        }
    }

    let _ = std::fs::remove_file(&path);
});
