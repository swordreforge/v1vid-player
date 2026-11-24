//! DSF (`.dsf`) container: header, raw reader and PCM reader.
//!
//! The header carries `block_size` and `sample_bits` straight out of the file,
//! so this target is the one that probes how far a forged header can push an
//! allocation before the reader refuses it.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::dsd::{DsfHeader, DsfRawReader, DsfReader};

fuzz_target!(|data: &[u8]| {
    let path = common::write_temp("dsf", data);

    let header = DsfHeader::read(&path);

    if let Ok(mut raw) = DsfRawReader::open(&path) {
        for _ in 0..4 {
            match raw.next_block() {
                Ok(Some(_)) => {}
                _ => break,
            }
        }
    }

    if header.is_ok() {
        if let Ok(mut pcm) = DsfReader::open(&path) {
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
