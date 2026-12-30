//! The whole decode pipeline, through the one public entry that reaches it.
//!
//! `analyze_loudness` opens a `Reader` (Symphonia demuxer plus decoder for the
//! generic formats, or one of the native readers) and drains it, so this
//! target covers container probing, packet ordering, the resampler and the
//! EBU R128 analyser together — the path a corrupt download actually hits.

#![no_main]

mod common;

use libfuzzer_sys::fuzz_target;

/// Extensions the dispatcher routes on. The first byte picks one so a single
/// corpus can cover every reader.
const EXTENSIONS: [&str; 10] = [
    "mp3", "flac", "m4a", "ogg", "opus", "wav", "dff", "dsf", "tta", "shn",
];

fuzz_target!(|data: &[u8]| {
    let Some((&selector, payload)) = data.split_first() else {
        return;
    };
    let extension = EXTENSIONS[selector as usize % EXTENSIONS.len()];

    let path = common::write_temp(extension, payload);
    let _ = v1vid_core::analysis::analyze_loudness(&path);
    let _ = std::fs::remove_file(&path);
});
