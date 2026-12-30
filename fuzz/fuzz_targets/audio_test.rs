//! Audio-test strict container input layer: native streaming and span seek.
//!
//! The target treats arbitrary bytes as a file and exercises both the strict
//! full-file path and the FLAC `SeekSpan` path. The layer owns its RIFF/chunk
//! bounds and FLAC metadata scan, so this catches panics, infinite loops and
//! unbounded allocations in code the playback decoder never reaches.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::audio_test::{FlacSpanMode, OpenFile, StrictReader};

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("audio_test", data);

    if let Ok(open) = OpenFile::open_read_only(&path) {
        if let Ok(mut reader) = StrictReader::open_file(open, None, 16_384) {
            for _ in 0..32 {
                match reader.next_chunk() {
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        }
    }

    if let Ok(open) = OpenFile::open_read_only(&path) {
        if let Ok(mut reader) = StrictReader::open_file_with_flac_span_mode(
            open,
            Some((0, 2)),
            4096,
            FlacSpanMode::SeekSpan,
        ) {
            for _ in 0..16 {
                match reader.next_chunk() {
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        }
    }

    let _ = std::fs::remove_file(&path);
});
