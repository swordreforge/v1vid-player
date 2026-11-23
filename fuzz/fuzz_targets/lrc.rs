//! LRC parser and the encoding detector that feeds it.
//!
//! `decode_text` runs the UTF-8/UTF-16/GBK heuristics over arbitrary bytes, so
//! it is worth fuzzing on its own, not only through `parse_lrc`.

#![no_main]

use libfuzzer_sys::fuzz_target;
use v1vid_core::lyrics::{decode_text, parse_lrc};

fuzz_target!(|data: &[u8]| {
    let text = decode_text(data);
    let doc = parse_lrc(&text, "fuzz");

    // Query the timestamp lookup, which walks the parsed lines.
    let _ = doc.line_at(0);
    let _ = doc.line_at(i64::from(u32::from_be_bytes([
        data.first().copied().unwrap_or(0),
        data.get(1).copied().unwrap_or(0),
        data.get(2).copied().unwrap_or(0),
        data.get(3).copied().unwrap_or(0),
    ]) as i64));
});
