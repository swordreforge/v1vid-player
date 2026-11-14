//! Formatting helpers shared by the window shell, album page and services.

use v1vid_core::model::{CrossfeedMode, DsdMode, LoopMode, ReplayGainMode};

pub(crate) fn loop_mode_str(mode: LoopMode) -> &'static str {
    match mode {
        LoopMode::Off => "off",
        LoopMode::All => "all",
        LoopMode::One => "one",
    }
}

pub(crate) fn crossfeed_mode_str(mode: CrossfeedMode) -> &'static str {
    match mode {
        CrossfeedMode::Off => "off",
        CrossfeedMode::Weak => "weak",
        CrossfeedMode::Strong => "strong",
    }
}

pub(crate) fn replaygain_mode_str(mode: ReplayGainMode) -> &'static str {
    match mode {
        ReplayGainMode::Off => "off",
        ReplayGainMode::Track => "track",
        ReplayGainMode::Album => "album",
    }
}

pub(crate) fn dsd_mode_str(mode: DsdMode) -> &'static str {
    match mode {
        DsdMode::Auto => "auto",
        DsdMode::Native => "native",
        DsdMode::Pcm => "pcm",
    }
}

pub(crate) fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    format!("{:02}:{:02}", total / 60, total % 60)
}
