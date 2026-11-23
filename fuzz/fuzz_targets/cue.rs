//! CUE sheet parser: arbitrary bytes through encoding detection and the
//! line-oriented grammar.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = v1vid_core::cue::parse(data);
});
