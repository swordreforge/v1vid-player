use std::io::ErrorKind;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::analysis::AnalysisStatus;
use crate::api::dto::{CreatedPlaylist, OutputPreferenceStatus, PlaylistEntry, PlaylistSummary};
use crate::dac::DacStatus;
use crate::eq::{EqConfig, EqPreset};
use crate::equal_loudness::EqualLoudnessConfig;
use crate::error::{Error, Result};
use crate::ipc;
use crate::lyrics::LyricDoc;
use crate::model::{AudioMode, DsdMode, LoopMode, PlayerState, ReplayGainMode, Track};
use crate::scan::ScanStatus;
use crate::sink::SinkInfo;
use crate::spatial::{CrossfeedPreset, HrtfConfig, SpatialPreset, SpatialState};
use crate::spectrum::SpectrumResponse;

/// Per-process request timeout. `ctl` keeps the CLI default; the UI and the
/// lyrics overlay lower it so a daemon that stops answering cannot hold the
/// window for fifteen seconds.
static REQUEST_TIMEOUT_MS: AtomicU64 = AtomicU64::new(15_000);

pub fn set_request_timeout(timeout: Duration) {
    REQUEST_TIMEOUT_MS.store(timeout.as_millis() as u64, Ordering::Relaxed);
}

fn request_timeout() -> Duration {
    Duration::from_millis(REQUEST_TIMEOUT_MS.load(Ordering::Relaxed))
}

/// One request with the process timeout. A socket read timeout arrives as
/// `WouldBlock` on Linux, so it is reported as "no answer" rather than as a
/// raw I/O error the status bar would show verbatim.
fn call(method: &str, params: Value) -> Result<Value> {
    ipc::request_with_timeout(method, params, request_timeout()).map_err(|error| match error {
        Error::Io(source)
            if matches!(source.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            Error::Ipc(format!(
                "daemon 无响应（{} 秒内未返回）",
                request_timeout().as_secs_f32()
            ))
        }
        other => other,
    })
}

fn get<T: DeserializeOwned>(method: &str, params: Value) -> Result<T> {
    let value = call(method, params)?;
    serde_json::from_value(value).map_err(Error::from)
}

fn send(method: &str, params: Value) -> Result<()> {
    call(method, params)?;
    Ok(())
}

// Session / playback state.

pub fn player_state() -> Result<PlayerState> {
    get("player.state", json!({}))
}

/// Peak amplitude of the last audio block, 0..1. Meant for fast polling while
/// a visualisation is on screen.
pub fn player_level() -> Result<f32> {
    let value = call("player.level", json!({}))?;
    value
        .get("level")
        .and_then(Value::as_f64)
        .map(|level| level as f32)
        .ok_or_else(|| Error::Ipc("player.level: missing level".into()))
}

pub fn player_queue() -> Result<Vec<Track>> {
    get("player.queue", json!({}))
}

pub fn lyrics_get(path: &str) -> Result<Option<LyricDoc>> {
    get("lyrics.get", json!({ "path": path }))
}

pub fn lyrics_layer(layer: &str) -> Result<()> {
    send("lyrics.layer", json!({ "layer": layer }))
}

pub fn lyrics_meting() -> Result<String> {
    let value: Value = get("lyrics.meting", json!({}))?;
    Ok(value
        .get("url")
        .and_then(|url| url.as_str())
        .unwrap_or_default()
        .to_string())
}

pub fn lyrics_meting_set(url: &str) -> Result<()> {
    send("lyrics.meting", json!({ "url": url }))
}

pub fn frontend_set(
    ui: Option<bool>,
    lyrics: Option<bool>,
    restart_lyrics: bool,
    restart_ui: bool,
) -> Result<()> {
    let mut params = serde_json::Map::new();
    if let Some(ui) = ui {
        params.insert("ui".into(), json!(ui));
    }
    if let Some(lyrics) = lyrics {
        params.insert("lyrics".into(), json!(lyrics));
    }
    if restart_lyrics {
        params.insert("restart_lyrics".into(), json!(true));
    }
    if restart_ui {
        params.insert("restart_ui".into(), json!(true));
    }
    send("frontend.set", Value::Object(params))
}

/// Ask for a one-shot UI surface and restart the UI into it. This is what the
/// tray's "main window" uses, so wallpaper mode cannot swallow it.
pub fn frontend_request_surface(surface: &str) -> Result<()> {
    send(
        "frontend.set",
        json!({ "ui": true, "ui_request": surface, "restart_ui": true }),
    )
}

/// Report the surface this UI created, so the tray shows what is on screen.
pub fn frontend_report_surface(surface: &str) -> Result<()> {
    send("frontend.set", json!({ "ui_surface": surface }))
}

pub fn app_quit() -> Result<()> {
    send("app.quit", json!({}))
}

/// Version of the daemon that answered, i.e. the build actually running.
pub fn app_version() -> Result<String> {
    get("app.version", json!({}))
}

// Transport.

pub fn player_play_queue(paths: &[String], index: usize) -> Result<()> {
    send(
        "player.play_queue",
        json!({ "paths": paths, "index": index }),
    )
}

pub fn player_play(path: &str) -> Result<()> {
    send("player.play", json!({ "path": path }))
}

pub fn player_jump(index: usize) -> Result<()> {
    send("player.jump", json!({ "index": index }))
}

pub fn player_next() -> Result<()> {
    send("player.next", json!({}))
}

pub fn player_previous() -> Result<()> {
    send("player.previous", json!({}))
}

pub fn player_pause() -> Result<()> {
    send("player.pause", json!({}))
}

pub fn player_resume() -> Result<()> {
    send("player.resume", json!({}))
}

pub fn player_stop() -> Result<()> {
    send("player.stop", json!({}))
}

pub fn player_seek(position_ms: u64) -> Result<()> {
    send("player.seek", json!({ "position_ms": position_ms }))
}

pub fn player_volume(volume: f32) -> Result<()> {
    send(
        "player.volume",
        json!({ "volume": volume, "persist": true }),
    )
}

/// Moves the slider without writing `config.json`; a release sends the
/// persisted version so a drag does not rewrite the file on every step.
pub fn player_volume_preview(volume: f32) -> Result<()> {
    send(
        "player.volume",
        json!({ "volume": volume, "persist": false }),
    )
}

pub fn player_hardware_volume(volume: f32) -> Result<()> {
    send(
        "player.hardware_volume",
        json!({ "volume": volume, "persist": true }),
    )
}

pub fn player_hardware_volume_preview(volume: f32) -> Result<()> {
    send(
        "player.hardware_volume",
        json!({ "volume": volume, "persist": false }),
    )
}

// Playback options.

pub fn player_loop(mode: LoopMode) -> Result<()> {
    send("player.loop", json!({ "mode": mode.as_str() }))
}

pub fn player_crossfade(crossfade_ms: u64) -> Result<()> {
    send("player.crossfade", json!({ "crossfade_ms": crossfade_ms }))
}

pub fn player_audio_mode(mode: AudioMode) -> Result<()> {
    send("player.audio_mode", json!({ "mode": mode.as_str() }))
}

pub fn player_dsd(mode: DsdMode) -> Result<()> {
    send("player.dsd", json!({ "mode": mode.as_str() }))
}

/// Enables the down-converted passthrough path for over-limit DSD files.
pub fn player_dsd_convert(enabled: bool) -> Result<()> {
    send("player.dsd.convert", json!({ "enabled": enabled }))
}

/// Highest DSD multiple the native path may use (64/128/256/512/1024).
pub fn player_dsd_max(max: Option<u32>) -> Result<u32> {
    let value = call(
        "player.dsd.max",
        match max {
            Some(max) => json!({ "max": max }),
            None => json!({}),
        },
    )?;

    Ok(value.get("max").and_then(Value::as_u64).unwrap_or_default() as u32)
}

pub fn player_eq(enabled: bool) -> Result<()> {
    send("player.eq", json!({ "enabled": enabled }))
}

pub fn player_loudness(enabled: bool) -> Result<()> {
    send("player.loudness", json!({ "enabled": enabled }))
}

pub fn player_loudness_amount(amount: f32) -> Result<()> {
    send("player.loudness", json!({ "amount": amount }))
}

pub fn player_loudness_get() -> Result<EqualLoudnessConfig> {
    get("player.loudness.get", json!({}))
}

pub fn player_eq_get() -> Result<EqConfig> {
    get("player.eq.get", json!({}))
}

/// Stores a preset at runtime. `persist=false` is for the UI's live preview;
/// callers must send `true` when the edit should survive a restart.
pub fn player_eq_set(preset: &EqPreset, enabled: bool, persist: bool) -> Result<()> {
    send(
        "player.eq.set",
        json!({ "preset": preset, "enabled": enabled, "persist": persist }),
    )
}

pub fn player_eq_preset_list() -> Result<EqConfig> {
    get("player.eq.preset.list", json!({}))
}

pub fn player_eq_preset_save(preset: &EqPreset) -> Result<EqConfig> {
    get("player.eq.preset.save", json!({ "preset": preset }))
}

pub fn player_eq_preset_load(name: &str) -> Result<EqConfig> {
    get("player.eq.preset.load", json!({ "name": name }))
}

pub fn player_eq_preset_delete(name: &str) -> Result<EqConfig> {
    get("player.eq.preset.delete", json!({ "name": name }))
}

pub fn player_eq_import(path: &str) -> Result<()> {
    send("player.eq.import", json!({ "path": path }))
}

pub fn player_spatial(enabled: bool) -> Result<()> {
    send("player.spatial", json!({ "enabled": enabled }))
}

pub fn player_spatial_get() -> Result<SpatialState> {
    get("player.spatial.get", json!({}))
}

/// Loads and validates an IR file in the daemon, applies it to the active
/// spatial preset and (unless `persist=false`) saves the new path.
pub fn player_spatial_ir_load(path: &str, persist: bool) -> Result<SpatialState> {
    get(
        "player.spatial.ir.load",
        json!({ "path": path, "persist": persist }),
    )
}

/// Validates a SOFA HRTF config in the daemon, applies it to the active spatial
/// preset and (unless `persist=false`) saves it.
pub fn player_spatial_hrtf_load(hrtf: &HrtfConfig, persist: bool) -> Result<SpatialState> {
    get(
        "player.spatial.hrtf.load",
        json!({ "hrtf": hrtf, "persist": persist }),
    )
}

/// Stores a spatial preset at runtime. `persist=false` is the UI preview path;
/// `true` writes `config.json`.
pub fn player_spatial_set(preset: &SpatialPreset, enabled: bool, persist: bool) -> Result<()> {
    send(
        "player.spatial.set",
        json!({ "preset": preset, "enabled": enabled, "persist": persist }),
    )
}

pub fn player_spatial_preset_list() -> Result<SpatialState> {
    get("player.spatial.preset.list", json!({}))
}

pub fn player_spatial_preset_save(preset: &SpatialPreset) -> Result<SpatialState> {
    get("player.spatial.preset.save", json!({ "preset": preset }))
}

pub fn player_spatial_preset_load(name: &str) -> Result<SpatialState> {
    get("player.spatial.preset.load", json!({ "name": name }))
}

pub fn player_spatial_preset_delete(name: &str) -> Result<SpatialState> {
    get("player.spatial.preset.delete", json!({ "name": name }))
}

/// Cached average spectrum of the current track; starts a background analysis
/// on the first call and reports `running` until it finishes.
pub fn player_spectrum() -> Result<SpectrumResponse> {
    get("player.spectrum", json!({}))
}

pub fn player_replaygain(mode: ReplayGainMode) -> Result<()> {
    send("player.replaygain", json!({ "mode": mode.as_str() }))
}

pub fn player_replaygain_target(lufs: f32) -> Result<()> {
    send("player.replaygain.target", json!({ "lufs": lufs }))
}

pub fn player_crossfeed(preset: CrossfeedPreset) -> Result<()> {
    send("player.crossfeed", json!({ "mode": preset.as_str() }))
}

// Library.

pub fn library_list() -> Result<Vec<Track>> {
    get("library.list", json!({}))
}

/// Starts a library scan and returns at once; follow it with
/// `library_scan_status`. A scan that is already running is reported instead.
pub fn library_scan() -> Result<ScanStatus> {
    get("library.scan", json!({}))
}

pub fn library_scan_status() -> Result<ScanStatus> {
    get("library.scan.status", json!({}))
}

/// Starts a scan and waits for it to finish. For the CLI only: the UI follows a
/// scan through `library_scan_status` so it never blocks on one.
pub fn library_scan_wait() -> Result<ScanStatus> {
    let mut status = library_scan()?;
    while status.running {
        std::thread::sleep(std::time::Duration::from_millis(500));
        status = library_scan_status()?;
    }
    Ok(status)
}

pub fn library_roots() -> Result<Vec<String>> {
    get("library.roots", json!({}))
}

/// Adds a scan root, persists it and starts a scan. Returns the full list.
pub fn library_roots_add(path: &str) -> Result<Vec<String>> {
    get("library.roots.add", json!({ "path": path }))
}

/// Stops scanning a root. Already indexed rows are kept.
pub fn library_roots_remove(path: &str) -> Result<Vec<String>> {
    get("library.roots.remove", json!({ "path": path }))
}

/// Whether a file without an embedded picture may borrow a cover image from
/// its directory. `true` is the strict default: no cover is shown.
pub fn library_covers() -> Result<bool> {
    let value: Value = get("library.covers", json!({}))?;
    Ok(strict_covers_from(&value, true))
}

/// Changes the strict cover policy. The daemon rescans so existing rows lose
/// the borrowed covers they were indexed with.
pub fn library_covers_set(strict: bool) -> Result<bool> {
    let value: Value = get("library.covers", json!({ "strict": strict }))?;
    Ok(strict_covers_from(&value, strict))
}

fn strict_covers_from(value: &Value, fallback: bool) -> bool {
    value
        .get("strict")
        .and_then(Value::as_bool)
        .unwrap_or(fallback)
}

pub fn library_analyze(force: bool) -> Result<()> {
    send("library.analyze", json!({ "force": force }))
}

pub fn library_analyze_status() -> Result<AnalysisStatus> {
    get("library.analyze.status", json!({}))
}

// Playlists.

pub fn playlist_list() -> Result<Vec<PlaylistSummary>> {
    get("playlist.list", json!({}))
}

pub fn playlist_get(id: i64) -> Result<Vec<PlaylistEntry>> {
    get("playlist.get", json!({ "id": id }))
}

pub fn playlist_create(name: &str) -> Result<CreatedPlaylist> {
    get("playlist.create", json!({ "name": name }))
}

pub fn playlist_add_item(id: i64, path: &str) -> Result<()> {
    send("playlist.add_item", json!({ "id": id, "path": path }))
}

pub fn playlist_remove_item(id: i64, path: &str) -> Result<()> {
    send("playlist.remove_item", json!({ "id": id, "path": path }))
}

pub fn playlist_save_queue(name: &str) -> Result<()> {
    send("playlist.save_queue", json!({ "name": name }))
}

pub fn playlist_play(id: i64, index: usize) -> Result<()> {
    send("playlist.play", json!({ "id": id, "index": index }))
}

pub fn playlist_delete(id: i64) -> Result<()> {
    send("playlist.delete", json!({ "id": id }))
}

// Output routing.

pub fn output_sinks() -> Result<Vec<SinkInfo>> {
    get("output.sinks", json!({}))
}

pub fn output_select(node_name: &str) -> Result<()> {
    send("output.select", json!({ "node_name": node_name }))
}

pub fn output_preferred() -> Result<OutputPreferenceStatus> {
    get("output.preferred", json!({}))
}

pub fn output_preferred_clear() -> Result<()> {
    send("output.preferred.clear", json!({}))
}

// Device.

pub fn dac_status() -> Result<DacStatus> {
    get("dac.status", json!({}))
}
pub fn dac_set(field: &str, value: u8) -> Result<DacStatus> {
    get("dac.set", json!({ "field": field, "value": value }))
}

pub fn dac_balance(left: u8, right: u8) -> Result<DacStatus> {
    get("dac.balance", json!({ "left": left, "right": right }))
}
