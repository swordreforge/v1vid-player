//! TTML/AMLL lyric parser.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::lyrics::{decode_text, parse_ttml};

fuzz_target!(|data: &[u8]| {
    let text = decode_text(data);
    if let Some(doc) = parse_ttml(&text, "fuzz") {
        let timestamp = i64::from(u32::from_be_bytes([
            data.first().copied().unwrap_or(0),
            data.get(1).copied().unwrap_or(0),
            data.get(2).copied().unwrap_or(0),
            data.get(3).copied().unwrap_or(0),
        ])) as i64;
        let _ = doc.line_at(timestamp);
        for line in &doc.lines {
            let _ = line.tokens();
            for word in &line.words {
                let _ = word.start_ms;
            }
        }
    }
});
