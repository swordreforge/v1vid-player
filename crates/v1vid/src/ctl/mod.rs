//! CLI role: typed calls to the running daemon.

use std::time::Duration;

use serde_json::json;

use v1vid_core::api::{self, VocalClass};
use v1vid_core::eq::{DynamicMode, DynamicParams, EqPreset, FilterKind};
use v1vid_core::model::{AudioMode, DsdMode, LoopMode, ReplayGainMode};
use v1vid_core::spatial::{CrossfeedPreset, HrtfProfile, SpatialPreset};

mod args;
mod audio_test;
mod device;
mod eq;
mod library;
mod lyrics;
mod metadata;
mod organize;
mod playback;
mod refs;
mod simple;
mod slim;
mod spatial;
mod vocal;

use args::*;

pub fn run() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(2).collect();
    let command = args.first().map(String::as_str).unwrap_or("");
    let second = args.get(1).map(String::as_str);
    let third = args.get(2).map(String::as_str);

    if command == "queue" {
        return playback::queue(&args);
    }
    if command == "dac" && second == Some("balance") {
        return device::dac_balance(&args);
    }
    if command == "dac" && second == Some("set") {
        return device::dac_set(&args);
    }
    if command == "lyric" {
        return lyrics::lyric();
    }
    if command == "loudness" {
        return playback::loudness(second, &args);
    }
    if command == "eq" {
        return eq::run(second, third, &args);
    }
    if command == "spatial" {
        return spatial::run(second, third, &args);
    }
    if command == "lyrics" && second == Some("meting") {
        return lyrics::meting(third);
    }
    if command == "lyrics" && matches!(second, Some("overlay") | Some("background")) {
        return lyrics::layer(second.unwrap_or("overlay"));
    }
    if command == "crossfeed" {
        return playback::crossfeed(second);
    }
    if command == "replaygain" || command == "rg" {
        return playback::replaygain(second, &args);
    }
    if command == "analyze" {
        return library::analyze(second);
    }
    if command == "organize" {
        return organize::run(second, &args);
    }
    if command == "metadata" {
        return metadata::run(second, &args);
    }
    if command == "slim" {
        return slim::run(second, &args);
    }
    if command == "audio-test" {
        return audio_test::run(second, &args);
    }
    if command == "refs" {
        return refs::run(second, &args);
    }
    if command == "vocal" {
        return vocal::run(second, &args);
    }
    if command == "output" {
        return device::output(second, &args);
    }
    if command == "quit" {
        return device::quit();
    }
    simple::run(command, second, third)
}
