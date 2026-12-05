//! Scene JSON: the file the scene panel loads and rewrites.
//!
//! Every panel edit deserializes, sanitizes, validates and writes the whole
//! scene back, so a panic in any of those steps is a crash in the editor.
//! Shader compilation is deliberately out of scope: it needs files on disk and
//! its cost is better spent in `tests/shadertoy_compat.rs`.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_ui::stage::scene::{Background, Scene, pass_channel_depths};

fuzz_target!(|data: &[u8]| {
    let Ok(text) = std::str::from_utf8(data) else {
        return;
    };
    let Ok(scene) = serde_json::from_str::<Scene>(text) else {
        return;
    };

    let clean = scene.sanitized();
    let _ = clean.validate();

    // The editor rewrites the file after each edit, so the written text has to
    // load back into the same scene: otherwise the next edit starts from
    // different values than the panel showed.
    let written = serde_json::to_string(&clean).expect("a scene serializes");
    let reparsed: Scene = serde_json::from_str(&written).expect("a written scene parses");
    assert_eq!(reparsed, clean, "a scene does not round-trip");

    // Counts the shader runtime divides by, allocates buffers for and draws
    // with. They are clamped before use, and the clamp has to hold for every
    // scene the editor would write.
    if let Background::Shader {
        channels, buffers, ..
    } = &clean.background
    {
        for depth in pass_channel_depths(&clean.background, &channels) {
            assert!(
                (1..=128).contains(&depth),
                "channel depth {depth} is out of range"
            );
        }
        for buffer in buffers.iter().into_iter().flatten() {
            let depth = buffer.pass().depth;
            assert!(
                (1..=128).contains(&depth),
                "buffer depth {depth} is out of range"
            );
        }
    }
});
