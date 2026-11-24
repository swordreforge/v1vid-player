//! AAC decoder wrapper: arbitrary AudioSpecificConfig and packet bytes.
//!
//! `AacDecoder::new` hands the ASC to `fdk-aac-rs` and `decode` hands it a
//! raw frame, so this exercises the decoder's own validation plus our trimming
//! arithmetic (`trim_start`/`trim_end`, channel and rate negotiation).

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::aac::AacDecoder;

fuzz_target!(|data: &[u8]| {
    let Some((&asc_len, rest)) = data.split_first() else {
        return;
    };
    let Some((&trims, rest)) = rest.split_first() else {
        return;
    };

    let asc_len = (asc_len as usize % 8).min(rest.len());
    let (asc, packet) = rest.split_at(asc_len);

    let Ok(mut decoder) = AacDecoder::new(asc, 48_000, 2) else {
        return;
    };

    let trim_start = (trims & 0x0f) as usize;
    let trim_end = (trims >> 4) as usize;
    let _ = decoder.decode(packet, trim_start, trim_end);
});
