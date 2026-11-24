//! DST frame decoder: arbitrary bytes straight into `decode_frame`.
//!
//! This is the hand-written port, so it gets the most direct target: no
//! container, no file, just the bit-level parser and the arithmetic decoder.
//! A panic here is a bug in our own code, not in a dependency.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::decode::dst::{DstDecoder, frame_bytes_per_channel};

fuzz_target!(|data: &[u8]| {
    let Some((&selector, payload)) = data.split_first() else {
        return;
    };

    let channels = (selector % 6) as usize + 1;
    let Some(mut decoder) = DstDecoder::new(channels) else {
        return;
    };

    // One realistic DSD64 frame length plus a short one derived from the
    // input, so the size-dependent branches both get exercised without
    // spending 6 MB per iteration.
    let realistic = frame_bytes_per_channel(2_822_400).unwrap();
    let short = (payload.len() % 64).max(1);

    for bytes_per_channel in [realistic, short] {
        let mut out = vec![0u8; bytes_per_channel * channels];
        let _ = decoder.decode_frame(payload, &mut out, bytes_per_channel);
    }
});
