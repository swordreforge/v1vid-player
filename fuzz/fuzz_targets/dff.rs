//! DSDIFF (`.dff`) container: header, raw reader and PCM reader.
//!
//! Covers the chunk walk, the `DST ` frame index and the per-frame decode,
//! which is where a malformed file can otherwise loop or allocate.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::dsd::{DffHeader, DffRawReader, DffReader};

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("dff", data);

    let header = DffHeader::read(&path);

    if let Ok(mut raw) = DffRawReader::open(&path) {
        for _ in 0..4 {
            match raw.next_block() {
                Ok(Some(_)) => {}
                _ => break,
            }
        }
    }

    // The PCM reader runs the FIR stage; a handful of blocks is enough to
    // reach the decode path without turning every iteration into a filter run.
    if header.is_ok() {
        if let Ok(mut pcm) = DffReader::open(&path) {
            for _ in 0..2 {
                match pcm.next_pcm() {
                    Ok(Some(_)) => {}
                    _ => break,
                }
            }
        }
    }

    let _ = std::fs::remove_file(&path);
});
