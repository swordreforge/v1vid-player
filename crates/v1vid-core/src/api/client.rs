use std::io::ErrorKind;
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::analysis::AnalysisStatus;
use crate::api::dto::{
    AudioTestAnalyzeRequest, AudioTestEntry, AudioTestReportPage, AudioTestStatus, CreatedPlaylist,
    JournalArchiveResult, LibrarySnapshot, LibrarySync, LyricsReply, LyricsState,
    MetadataInventory, MetadataPlan, MetadataPlanOptions, MetadataStatus, OrganizePlan,
    OrganizeStatus, OutputPreferenceStatus, PlaylistEntry, PlaylistSnapshot, PlaylistSummary,
    ReferenceList, ReferenceRemoveResult, ReferenceVerifyReport, SlimAnalyzeOptions, SlimPlan,
    SlimPlanRequest, SlimPurgePlan, SlimPurgeRequest, SlimQuarantineList, SlimResult, SlimStatus,
    VocalClass, VocalSnapshot,
};
use crate::dac::DacStatus;
use crate::eq::{EqConfig, EqPreset};
use crate::equal_loudness::EqualLoudnessConfig;
use crate::error::{Error, Result};
use crate::ipc;
use crate::ipc::protocol::{
    BINARY_FORMAT_ORGANIZE_PLAN_RKYV, BINARY_FORMAT_PLAYLIST_RKYV, BINARY_FORMAT_QUEUE_RKYV,
    BINARY_FORMAT_SNAPSHOT_RKYV, BINARY_FORMAT_SYNC_RKYV, BINARY_SCHEMA_ORGANIZE_PLAN,
    BINARY_SCHEMA_PLAYLIST, BINARY_SCHEMA_QUEUE, BINARY_SCHEMA_SNAPSHOT, BINARY_SCHEMA_SYNC,
    RawResponse,
};
use crate::lyrics::LyricDoc;
use crate::model::{AudioMode, DsdMode, LoopMode, PlayerState, ReplayGainMode, Track};
use crate::scan::ScanStatus;
use crate::sink::SinkInfo;
use crate::spatial::{CrossfeedPreset, HrtfConfig, SpatialPreset, SpatialState};
use crate::spectrum::SpectrumResponse;
use crate::vocal::VocalStatus;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

fn request_timeout() -> Duration {
    REQUEST_TIMEOUT
}

/// Metadata inventory/plan run file probes and optional provider queries in
/// the daemon handler and may take longer than ordinary requests.
const METADATA_INVENTORY_TIMEOUT: Duration = Duration::from_secs(30);
const METADATA_PLAN_TIMEOUT: Duration = Duration::from_secs(120);

/// Organizer planning probes audio tags and hashes files that need an
/// `(Instrumental)` tag rewrite; on a large library that can exceed the
/// ordinary request timeout, and apply rebuilds the same plan to verify its
/// token before starting the background move job.
const ORGANIZE_PLAN_TIMEOUT: Duration = Duration::from_secs(180);

fn metadata_inventory_timeout() -> Duration {
    request_timeout().max(METADATA_INVENTORY_TIMEOUT)
}

fn metadata_plan_timeout() -> Duration {
    request_timeout().max(METADATA_PLAN_TIMEOUT)
}

fn organize_plan_timeout() -> Duration {
    request_timeout().max(ORGANIZE_PLAN_TIMEOUT)
}

/// Map transport errors once so every request path reports a timeout or an
/// oversized frame consistently.
fn map_request_error(error: Error, timeout: Duration) -> Error {
    match error {
        Error::Io(source)
            if matches!(source.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
        {
            Error::Ipc(format!(
                "daemon 无响应（{} 秒内未返回）",
                timeout.as_secs_f32()
            ))
        }
        Error::MessageTooLarge => Error::Ipc(format!(
            "消息超过 {} MiB 上限（曲库过大或 v1vid 组件版本不一致）",
            crate::ipc::protocol::MAX_MESSAGE >> 20
        )),
        other => other,
    }
}

/// One request with the process timeout. A socket read timeout arrives as
/// `WouldBlock` on Linux, so it is reported as "no answer" rather than as a
/// raw I/O error the status bar would show verbatim.
fn request_with_timeout<T: DeserializeOwned>(
    method: &str,
    params: Value,
    timeout: Duration,
) -> Result<T> {
    ipc::request_with_timeout(method, params, timeout)
        .map_err(|error| map_request_error(error, timeout))
}

fn request<T: DeserializeOwned>(method: &str, params: Value) -> Result<T> {
    request_with_timeout(method, params, request_timeout())
}

fn request_raw(method: &str, params: Value) -> Result<RawResponse> {
    request_raw_with_timeout(method, params, request_timeout())
}

fn request_raw_with_timeout(method: &str, params: Value, timeout: Duration) -> Result<RawResponse> {
    ipc::request_raw_with_timeout(method, params, timeout)
        .map_err(|error| map_request_error(error, timeout))
}

fn call(method: &str, params: Value) -> Result<Value> {
    request(method, params)
}

fn get<T: DeserializeOwned>(method: &str, params: Value) -> Result<T> {
    request(method, params)
}

fn send(method: &str, params: Value) -> Result<()> {
    let _: serde::de::IgnoredAny = request(method, params)?;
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

pub fn player_queue() -> Result<LibrarySnapshot> {
    decode_queue_response(request_raw("player.queue", json!({ "format": "rkyv" }))?)
}

fn decode_queue_response(response: RawResponse) -> Result<LibrarySnapshot> {
    match response {
        RawResponse::Binary {
            format,
            schema,
            payload,
        } => {
            if format != BINARY_FORMAT_QUEUE_RKYV {
                return Err(Error::Ipc(format!("不支持的队列快照格式：{format}")));
            }
            if schema != BINARY_SCHEMA_QUEUE {
                return Err(Error::Ipc(format!(
                    "队列快照版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_QUEUE}），请更新 v1vid 组件"
                )));
            }
            LibrarySnapshot::from_rkyv(&payload)
        }
        RawResponse::Json(raw) => {
            let tracks: Vec<Track> = serde_json::from_str(&raw).map_err(Error::from)?;
            Ok(LibrarySnapshot::from_tracks(tracks))
        }
    }
}

pub fn lyrics_get(path: &str) -> Result<Option<LyricDoc>> {
    get("lyrics.get", json!({ "path": path }))
}

/// State-aware lyrics lookup used by UIs so a terminal miss (missing cache,
/// instrumental classification or invalid album reference) stops IPC polling.
/// Older daemons fall back to `lyrics.get`: a document becomes `found` and a
/// null answer stays `pending` because the old method cannot distinguish a
/// background lookup from a final miss.
pub fn lyrics_lookup(path: &str) -> Result<LyricsReply> {
    match get::<LyricsReply>("lyrics.lookup", json!({ "path": path })) {
        Ok(reply) => Ok(reply),
        Err(error) if error.to_string().contains("unknown method") => Ok(match lyrics_get(path)? {
            Some(doc) => LyricsReply::found(doc),
            None => LyricsReply::state(LyricsState::Pending),
        }),
        Err(error) => Err(error),
    }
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

/// Compact library list for the main UI and lite shell. Repeated artist,
/// album, codec and artwork strings are interned in the snapshot; UI/lite
/// consume borrowed [`LibraryRow`](crate::api::dto::LibraryRow) views.
///
/// Requests the rkyv binary frame, while an older daemon that ignores the
/// `format` parameter falls back to the JSON envelope transparently.
pub fn library_snapshot() -> Result<LibrarySnapshot> {
    decode_snapshot_response(request_raw(
        "library.snapshot",
        json!({ "format": "rkyv" }),
    )?)
}

fn decode_snapshot_response(response: RawResponse) -> Result<LibrarySnapshot> {
    match response {
        RawResponse::Binary {
            format,
            schema,
            payload,
        } => {
            if format != BINARY_FORMAT_SNAPSHOT_RKYV {
                return Err(Error::Ipc(format!("不支持的曲库快照格式：{format}")));
            }
            if schema != BINARY_SCHEMA_SNAPSHOT {
                return Err(Error::Ipc(format!(
                    "曲库快照版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_SNAPSHOT}），请更新 v1vid 组件"
                )));
            }
            LibrarySnapshot::from_rkyv(&payload)
        }
        RawResponse::Json(raw) => serde_json::from_str(&raw).map_err(Error::from),
    }
}

/// Incremental library refresh: asks for changes after `since_revision` and
/// receives `LibrarySync` (binary format id 4). An older daemon ignores the
/// parameter and answers with the full `LibrarySnapshot` (format id 1 or
/// JSON); both are converted to `full = true, revision = 0`, so the next
/// request retries as a full sync safely.
pub fn library_sync(since_revision: u64) -> Result<LibrarySync> {
    decode_sync_response(request_raw(
        "library.snapshot",
        json!({ "since_revision": since_revision, "format": "rkyv" }),
    )?)
}

fn decode_sync_response(response: RawResponse) -> Result<LibrarySync> {
    match response {
        RawResponse::Binary {
            format,
            schema,
            payload,
        } => match format {
            BINARY_FORMAT_SYNC_RKYV => {
                if schema != BINARY_SCHEMA_SYNC {
                    return Err(Error::Ipc(format!(
                        "曲库增量快照版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_SYNC}），请更新 v1vid 组件"
                    )));
                }
                LibrarySync::from_rkyv(&payload)
            }
            BINARY_FORMAT_SNAPSHOT_RKYV => {
                if schema != BINARY_SCHEMA_SNAPSHOT {
                    return Err(Error::Ipc(format!(
                        "曲库快照版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_SNAPSHOT}），请更新 v1vid 组件"
                    )));
                }
                let snapshot = LibrarySnapshot::from_rkyv(&payload)?;
                Ok(LibrarySync::full(0, snapshot))
            }
            other => Err(Error::Ipc(format!("不支持的曲库增量快照格式：{other}"))),
        },
        RawResponse::Json(raw) => {
            if let Ok(sync) = serde_json::from_str::<LibrarySync>(&raw) {
                return Ok(sync);
            }
            let snapshot: LibrarySnapshot = serde_json::from_str(&raw).map_err(Error::from)?;
            Ok(LibrarySync::full(0, snapshot))
        }
    }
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

pub fn library_vocal_snapshot() -> Result<VocalSnapshot> {
    get("library.vocal.snapshot", json!({}))
}

/// Starts the user-initiated vocal/instrumental classification job. Follow its
/// progress with [`library_vocal_status`].
pub fn library_vocal_analyze(force: bool) -> Result<()> {
    send("library.vocal.analyze", json!({ "force": force }))
}

pub fn library_vocal_status() -> Result<VocalStatus> {
    get("library.vocal.status", json!({}))
}

pub fn library_vocal_cancel() -> Result<VocalStatus> {
    get("library.vocal.cancel", json!({}))
}

/// Sets a manual override (`vocal`, `instrumental` or `unknown`).
pub fn library_vocal_set(path: &str, class: VocalClass) -> Result<()> {
    send(
        "library.vocal.set",
        json!({ "path": path, "class": class.as_str() }),
    )
}

// Metadata-assisted tag/cover completion (dry-run inventory/plan, confirmed
// apply, rollback). Network providers are only used when options request them.

pub fn library_metadata_inventory() -> Result<MetadataInventory> {
    request_with_timeout(
        "library.metadata.inventory",
        json!({}),
        metadata_inventory_timeout(),
    )
}

/// Starts the background plan job and returns its initial status promptly.
/// Follow `library_metadata_status` and collect the plan with
/// [`library_metadata_plan_result`] once `planning` turns false.
pub fn library_metadata_plan_start(options: &MetadataPlanOptions) -> Result<MetadataStatus> {
    let value = request_with_timeout(
        "library.metadata.plan",
        serde_json::to_value(options).map_err(Error::from)?,
        metadata_plan_timeout(),
    )?;
    metadata_status_from(value)
}

/// Fetches the completed background plan once `planning` is false. Returns
/// the plan generation error when the job failed.
pub fn library_metadata_plan_result() -> Result<MetadataPlan> {
    request_with_timeout(
        "library.metadata.plan_result",
        json!({}),
        metadata_plan_timeout(),
    )
}

pub fn library_metadata_apply(token: &str, confirm: bool) -> Result<MetadataStatus> {
    let value = call(
        "library.metadata.apply",
        json!({ "token": token, "confirm": confirm }),
    )?;
    metadata_status_from(value)
}

pub fn library_metadata_status() -> Result<MetadataStatus> {
    get("library.metadata.status", json!({}))
}

pub fn library_metadata_rollback(id: Option<&str>) -> Result<MetadataStatus> {
    let params = match id {
        Some(id) => json!({ "id": id }),
        None => json!({}),
    };
    let value = call("library.metadata.rollback", params)?;
    metadata_status_from(value)
}

/// Archives settled applied metadata journals (optionally one id) into
/// `metadata/archive/`; explicit confirm is required because rollback history
/// is retired. Pending/corrupt journals are refused.
pub fn library_metadata_archive(id: Option<&str>, confirm: bool) -> Result<JournalArchiveResult> {
    let params = match id {
        Some(id) => json!({ "id": id, "confirm": confirm }),
        None => json!({ "confirm": confirm }),
    };
    request("library.metadata.archive", params)
}

fn metadata_status_from(value: Value) -> Result<MetadataStatus> {
    let status = value
        .get("status")
        .cloned()
        .ok_or_else(|| Error::Other("metadata response is missing status".into()))?;
    serde_json::from_value(status).map_err(Error::from)
}

// Classification-based file relocation (dry-run plan, confirmed apply, rollback).

/// Album-directory plan (the default for the UI and CLI).
pub fn library_organize_plan() -> Result<OrganizePlan> {
    library_organize_plan_mode("album")
}

/// Starts the background plan job and returns its initial status promptly.
/// Follow `library_organize_status` and collect the compacted plan with
/// [`library_organize_plan_result`] once `planning` turns false.
pub fn library_organize_plan_start(mode: &str) -> Result<OrganizeStatus> {
    let value = request_with_timeout(
        "library.organize.plan_start",
        json!({ "mode": mode }),
        organize_plan_timeout(),
    )?;
    organize_status_from(value)
}

/// Fetches the completed background plan once `planning` is false. Prefers
/// the rkyv binary frame and falls back to JSON from older daemons.
pub fn library_organize_plan_result() -> Result<OrganizePlan> {
    decode_organize_plan_response(request_raw_with_timeout(
        "library.organize.plan_result",
        json!({ "format": "rkyv" }),
        organize_plan_timeout(),
    )?)
}

fn decode_organize_plan_response(response: RawResponse) -> Result<OrganizePlan> {
    match response {
        RawResponse::Binary {
            format,
            schema,
            payload,
        } => {
            if format != BINARY_FORMAT_ORGANIZE_PLAN_RKYV {
                return Err(Error::Ipc(format!("不支持的整理计划格式：{format}")));
            }
            if schema != BINARY_SCHEMA_ORGANIZE_PLAN {
                return Err(Error::Ipc(format!(
                    "整理计划版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_ORGANIZE_PLAN}），请更新 v1vid 组件"
                )));
            }
            OrganizePlan::from_rkyv(&payload)
        }
        RawResponse::Json(raw) => serde_json::from_str(&raw).map_err(Error::from),
    }
}

/// Explicit plan mode: `album` moves whole album directories; `file` is the
/// legacy per-media plan. Uses the async daemon job on current daemons and
/// falls back to the legacy synchronous method for older daemons.
pub fn library_organize_plan_mode(mode: &str) -> Result<OrganizePlan> {
    match request_with_timeout(
        "library.organize.plan_start",
        json!({ "mode": mode }),
        organize_plan_timeout(),
    ) {
        Ok(value) => {
            let mut status = organize_status_from(value)?;
            while status.planning {
                std::thread::sleep(Duration::from_millis(100));
                status = library_organize_status()?;
            }
            library_organize_plan_result()
        }
        Err(error) if error.to_string().contains("unknown method") => request_with_timeout(
            "library.organize.plan",
            json!({ "mode": mode }),
            organize_plan_timeout(),
        ),
        Err(error) => Err(error),
    }
}

/// Starts moving files from a previously previewed plan token. Requires
/// `confirm = true`; stale tokens and active playback are rejected by the
/// daemon. Follow progress with [`library_organize_status`].
pub fn library_organize_apply(token: &str, confirm: bool) -> Result<OrganizeStatus> {
    let value = request_with_timeout(
        "library.organize.apply",
        json!({ "token": token, "confirm": confirm }),
        organize_plan_timeout(),
    )?;
    organize_status_from(value)
}

/// Immediately moves the album side of one manually classified track into the
/// category directory, merging into an existing target album folder.
pub fn library_organize_move_path(path: &str) -> Result<OrganizeStatus> {
    let value = request_with_timeout(
        "library.organize.move",
        json!({ "path": path }),
        organize_plan_timeout(),
    )?;
    organize_status_from(value)
}

pub fn library_organize_status() -> Result<OrganizeStatus> {
    get("library.organize.status", json!({}))
}

/// Rolls back the latest applied journal, or `id` when supplied.
pub fn library_organize_rollback(id: Option<&str>) -> Result<OrganizeStatus> {
    let params = match id {
        Some(id) => json!({ "id": id }),
        None => json!({}),
    };
    let value = call("library.organize.rollback", params)?;
    organize_status_from(value)
}

/// Archives settled applied organize journals (optionally one id and its
/// operation group) into `organize/archive/`; explicit confirm is required
/// because rollback history is retired. Pending/corrupt journals are refused.
pub fn library_organize_archive(id: Option<&str>, confirm: bool) -> Result<JournalArchiveResult> {
    let params = match id {
        Some(id) => json!({ "id": id, "confirm": confirm }),
        None => json!({ "confirm": confirm }),
    };
    request("library.organize.archive", params)
}

fn organize_status_from(value: Value) -> Result<OrganizeStatus> {
    let status = value
        .get("status")
        .cloned()
        .ok_or_else(|| Error::Other("organize response is missing status".into()))?;
    serde_json::from_value(status).map_err(Error::from)
}

// Read-only audio-test analysis (A1: analyze/status/result/detail/cancel).

const AUDIO_TEST_RESULT_TIMEOUT: Duration = Duration::from_secs(30);

pub fn library_audio_test_analyze(options: &AudioTestAnalyzeRequest) -> Result<AudioTestStatus> {
    request(
        "library.audio_test.analyze",
        serde_json::to_value(options).map_err(Error::from)?,
    )
}

pub fn library_audio_test_status(job_id: Option<&str>) -> Result<AudioTestStatus> {
    let params = match job_id {
        Some(job_id) => json!({ "job_id": job_id }),
        None => json!({}),
    };
    get("library.audio_test.status", params)
}

pub fn library_audio_test_result(
    report_id: &str,
    cursor: usize,
    limit: usize,
) -> Result<AudioTestReportPage> {
    library_audio_test_result_with_query(
        report_id,
        cursor,
        limit,
        &crate::api::dto::AudioTestQuery::default(),
    )
}

pub fn library_audio_test_result_with_query(
    report_id: &str,
    cursor: usize,
    limit: usize,
    query: &crate::api::dto::AudioTestQuery,
) -> Result<AudioTestReportPage> {
    request_with_timeout(
        "library.audio_test.result",
        json!({
            "report_id": report_id,
            "cursor": cursor,
            "limit": limit,
            "query": query,
        }),
        request_timeout().max(AUDIO_TEST_RESULT_TIMEOUT),
    )
}

pub fn library_audio_test_detail(report_id: &str, entry_id: &str) -> Result<AudioTestEntry> {
    get(
        "library.audio_test.detail",
        json!({ "report_id": report_id, "entry_id": entry_id }),
    )
}

pub fn library_audio_test_cancel(job_id: &str) -> Result<AudioTestStatus> {
    get("library.audio_test.cancel", json!({ "job_id": job_id }))
}

// Read-only library slimming analysis (phase 1: analyze/status/result/cancel).

const SLIM_RESULT_TIMEOUT: Duration = Duration::from_secs(60);
const SLIM_PLAN_TIMEOUT: Duration = Duration::from_secs(180);
const REFS_VERIFY_TIMEOUT: Duration = Duration::from_secs(120);

fn slim_status_from(value: Value) -> Result<SlimStatus> {
    let status = value
        .get("status")
        .cloned()
        .ok_or_else(|| Error::Other("slim response is missing status".into()))?;
    serde_json::from_value(status).map_err(Error::from)
}

/// Starts the background read-only slimming analysis and returns its initial status.
pub fn library_slim_analyze(options: &SlimAnalyzeOptions) -> Result<SlimStatus> {
    let value = request_with_timeout(
        "library.slim.analyze",
        serde_json::to_value(options).map_err(Error::from)?,
        request_timeout(),
    )?;
    slim_status_from(value)
}

pub fn library_slim_status() -> Result<SlimStatus> {
    get("library.slim.status", json!({}))
}

pub fn library_slim_result() -> Result<SlimResult> {
    request_with_timeout(
        "library.slim.result",
        json!({}),
        request_timeout().max(SLIM_RESULT_TIMEOUT),
    )
}

pub fn library_slim_cancel() -> Result<SlimStatus> {
    get("library.slim.cancel", json!({}))
}

/// Builds a dry-run plan/token from explicit remove/keeper pairs.
pub fn library_slim_plan(request: &SlimPlanRequest) -> Result<SlimPlan> {
    request_with_timeout(
        "library.slim.plan",
        serde_json::to_value(request).map_err(Error::from)?,
        request_timeout().max(SLIM_PLAN_TIMEOUT),
    )
}

pub fn library_slim_apply(token: &str, confirm: bool) -> Result<SlimStatus> {
    let value = request_with_timeout(
        "library.slim.apply",
        json!({ "token": token, "confirm": confirm }),
        request_timeout(),
    )?;
    slim_status_from(value)
}

pub fn library_slim_rollback(id: Option<&str>) -> Result<SlimStatus> {
    let params = match id {
        Some(id) => json!({ "id": id }),
        None => json!({}),
    };
    let value = request_with_timeout("library.slim.rollback", params, request_timeout())?;
    slim_status_from(value)
}

/// Lists quarantine operations and present quarantined files (read-only).
pub fn library_slim_quarantine_list() -> Result<SlimQuarantineList> {
    get("library.slim.quarantine.list", json!({}))
}

/// Builds the dry-run repeated-hash preview/token for permanent deletion.
pub fn library_slim_quarantine_plan(request: &SlimPurgeRequest) -> Result<SlimPurgePlan> {
    request_with_timeout(
        "library.slim.quarantine.plan",
        serde_json::to_value(request).map_err(Error::from)?,
        request_timeout().max(SLIM_PLAN_TIMEOUT),
    )
}

/// Permanently deletes the verified quarantine files for one confirmed token.
pub fn library_slim_quarantine_purge(token: &str, confirm: bool) -> Result<SlimStatus> {
    let value = request_with_timeout(
        "library.slim.quarantine.purge",
        json!({ "token": token, "confirm": confirm }),
        request_timeout(),
    )?;
    slim_status_from(value)
}

// Album-reference diagnostics and explicit removal.

pub fn library_refs_list() -> Result<ReferenceList> {
    get("library.refs.list", json!({}))
}

/// Read-only manifest/filesystem/DB verification; never rewrites anything.
pub fn library_refs_verify() -> Result<ReferenceVerifyReport> {
    request_with_timeout(
        "library.refs.verify",
        json!({}),
        request_timeout().max(REFS_VERIFY_TIMEOUT),
    )
}

/// Explicitly removes one declaration and its virtual row. Requires `confirm`;
/// only the manifest entry and virtual DB rows are removed, never audio files.
pub fn library_refs_remove(
    id: Option<&str>,
    path: Option<&str>,
    confirm: bool,
) -> Result<ReferenceRemoveResult> {
    let mut params = serde_json::Map::new();
    if let Some(id) = id {
        params.insert("id".into(), json!(id));
    }
    if let Some(path) = path {
        params.insert("path".into(), json!(path));
    }
    params.insert("confirm".into(), json!(confirm));
    request("library.refs.remove", Value::Object(params))
}

// Playlists.

pub fn playlist_list() -> Result<Vec<PlaylistSummary>> {
    get("playlist.list", json!({}))
}

pub fn playlist_get(id: i64) -> Result<PlaylistSnapshot> {
    decode_playlist_response(request_raw(
        "playlist.get",
        json!({ "id": id, "format": "rkyv" }),
    )?)
}

fn decode_playlist_response(response: RawResponse) -> Result<PlaylistSnapshot> {
    match response {
        RawResponse::Binary {
            format,
            schema,
            payload,
        } => {
            if format != BINARY_FORMAT_PLAYLIST_RKYV {
                return Err(Error::Ipc(format!("不支持的歌单快照格式：{format}")));
            }
            if schema != BINARY_SCHEMA_PLAYLIST {
                return Err(Error::Ipc(format!(
                    "歌单快照版本不一致（收到 {schema}，当前支持 {BINARY_SCHEMA_PLAYLIST}），请更新 v1vid 组件"
                )));
            }
            PlaylistSnapshot::from_rkyv(&payload)
        }
        RawResponse::Json(raw) => {
            let entries: Vec<PlaylistEntry> = serde_json::from_str(&raw).map_err(Error::from)?;
            Ok(PlaylistSnapshot::from_legacy_entries(entries))
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_snapshot() -> LibrarySnapshot {
        LibrarySnapshot::from_tracks(vec![Track {
            path: "/music/a.flac".into(),
            title: "A".into(),
            artist: "Artist".into(),
            ..Track::default()
        }])
    }

    #[test]
    fn lyrics_reply_states_serialize_and_only_pending_retries() {
        let found = LyricsReply::found(LyricDoc::default());
        let encoded = serde_json::to_value(&found).unwrap();
        assert_eq!(encoded["state"], "found");
        assert!(encoded.get("doc").is_some());
        assert!(!found.is_retryable());

        for (state, wire) in [
            (LyricsState::Pending, "pending"),
            (LyricsState::Missing, "missing"),
            (LyricsState::Instrumental, "instrumental"),
            (LyricsState::InvalidReference, "invalid_reference"),
        ] {
            let reply = LyricsReply::state(state);
            let encoded = serde_json::to_value(&reply).unwrap();
            assert_eq!(encoded["state"], wire);
            assert!(encoded.get("doc").is_none());
            assert_eq!(reply.is_retryable(), state == LyricsState::Pending);
        }
    }

    #[test]
    fn snapshot_response_accepts_rkyv_and_json_fallback() {
        let snapshot = sample_snapshot();

        let binary = RawResponse::Binary {
            format: BINARY_FORMAT_SNAPSHOT_RKYV,
            schema: BINARY_SCHEMA_SNAPSHOT,
            payload: snapshot.to_rkyv().unwrap(),
        };
        assert_eq!(
            serde_json::to_value(decode_snapshot_response(binary).unwrap()).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );

        let json = RawResponse::Json(serde_json::to_string(&snapshot).unwrap());
        assert_eq!(
            serde_json::to_value(decode_snapshot_response(json).unwrap()).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );
    }

    #[test]
    fn snapshot_response_reports_format_and_schema_mismatches() {
        let payload = sample_snapshot().to_rkyv().unwrap();
        let wrong_format = decode_snapshot_response(RawResponse::Binary {
            format: 9,
            schema: BINARY_SCHEMA_SNAPSHOT,
            payload: payload.clone(),
        })
        .unwrap_err();
        assert!(wrong_format.to_string().contains("不支持的曲库快照格式"));

        let wrong_schema = decode_snapshot_response(RawResponse::Binary {
            format: BINARY_FORMAT_SNAPSHOT_RKYV,
            schema: BINARY_SCHEMA_SNAPSHOT + 1,
            payload,
        })
        .unwrap_err();
        assert!(wrong_schema.to_string().contains("版本不一致"));

        let damaged = decode_snapshot_response(RawResponse::Binary {
            format: BINARY_FORMAT_SNAPSHOT_RKYV,
            schema: BINARY_SCHEMA_SNAPSHOT,
            payload: vec![1, 2, 3],
        })
        .unwrap_err();
        assert!(damaged.to_string().contains("rkyv decode snapshot"));
    }

    fn sample_sync() -> LibrarySync {
        LibrarySync {
            revision: 12,
            full: false,
            snapshot: Some(sample_snapshot()),
            removed: vec!["/music/gone.flac".into()],
        }
    }

    #[test]
    fn sync_response_accepts_rkyv_json_and_old_snapshot_fallbacks() {
        let sync = sample_sync();
        let decoded = decode_sync_response(RawResponse::Binary {
            format: BINARY_FORMAT_SYNC_RKYV,
            schema: BINARY_SCHEMA_SYNC,
            payload: sync.to_rkyv().unwrap(),
        })
        .unwrap();
        assert_eq!(decoded.revision, 12);
        assert!(!decoded.full);
        assert_eq!(decoded.removed, ["/music/gone.flac"]);
        assert_eq!(
            serde_json::to_value(&decoded.snapshot).unwrap(),
            serde_json::to_value(&sync.snapshot).unwrap()
        );

        let decoded =
            decode_sync_response(RawResponse::Json(serde_json::to_string(&sync).unwrap())).unwrap();
        assert_eq!(decoded.revision, 12);
        assert_eq!(decoded.removed, ["/music/gone.flac"]);

        let snapshot = sample_snapshot();
        let decoded = decode_sync_response(RawResponse::Binary {
            format: BINARY_FORMAT_SNAPSHOT_RKYV,
            schema: BINARY_SCHEMA_SNAPSHOT,
            payload: snapshot.to_rkyv().unwrap(),
        })
        .unwrap();
        assert_eq!(decoded.revision, 0);
        assert!(decoded.full);
        assert_eq!(
            serde_json::to_value(&decoded.snapshot).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );

        let decoded =
            decode_sync_response(RawResponse::Json(serde_json::to_string(&snapshot).unwrap()))
                .unwrap();
        assert_eq!(decoded.revision, 0);
        assert!(decoded.full);
        assert_eq!(
            serde_json::to_value(&decoded.snapshot).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );
    }

    #[test]
    fn sync_response_reports_format_schema_and_decode_errors() {
        let sync = sample_sync();
        let wrong_format = decode_sync_response(RawResponse::Binary {
            format: 99,
            schema: BINARY_SCHEMA_SYNC,
            payload: sync.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(
            wrong_format
                .to_string()
                .contains("不支持的曲库增量快照格式")
        );

        let wrong_schema = decode_sync_response(RawResponse::Binary {
            format: BINARY_FORMAT_SYNC_RKYV,
            schema: BINARY_SCHEMA_SYNC + 1,
            payload: sync.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(wrong_schema.to_string().contains("版本不一致"));

        let old_wrong_schema = decode_sync_response(RawResponse::Binary {
            format: BINARY_FORMAT_SNAPSHOT_RKYV,
            schema: BINARY_SCHEMA_SNAPSHOT + 1,
            payload: sample_snapshot().to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(old_wrong_schema.to_string().contains("曲库快照版本不一致"));

        let damaged = decode_sync_response(RawResponse::Binary {
            format: BINARY_FORMAT_SYNC_RKYV,
            schema: BINARY_SCHEMA_SYNC,
            payload: vec![1, 2, 3],
        })
        .unwrap_err();
        assert!(damaged.to_string().contains("rkyv decode sync"));
    }

    fn sample_playlist() -> PlaylistSnapshot {
        PlaylistSnapshot::from_items(vec![
            (
                "/music/a.flac".into(),
                Some(Track {
                    path: "/music/a.flac".into(),
                    title: "A".into(),
                    artist: "Artist".into(),
                    album: "Album".into(),
                    ..Track::default()
                }),
            ),
            ("/music/missing.flac".into(), None),
        ])
    }

    #[test]
    fn queue_response_accepts_rkyv_and_legacy_json() {
        let snapshot = sample_snapshot();
        let binary = RawResponse::Binary {
            format: BINARY_FORMAT_QUEUE_RKYV,
            schema: BINARY_SCHEMA_QUEUE,
            payload: snapshot.to_rkyv().unwrap(),
        };
        assert_eq!(
            serde_json::to_value(decode_queue_response(binary).unwrap()).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );

        let legacy = RawResponse::Json(
            serde_json::to_string(&vec![Track {
                path: "/music/a.flac".into(),
                title: "A".into(),
                artist: "Artist".into(),
                ..Track::default()
            }])
            .unwrap(),
        );
        let decoded = decode_queue_response(legacy).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded.row(0).unwrap().path(), "/music/a.flac");

        let mismatch = decode_queue_response(RawResponse::Binary {
            format: 99,
            schema: BINARY_SCHEMA_QUEUE,
            payload: snapshot.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(mismatch.to_string().contains("不支持的队列快照格式"));
    }

    #[test]
    fn playlist_response_accepts_rkyv_and_legacy_json() {
        let snapshot = sample_playlist();
        let binary = RawResponse::Binary {
            format: BINARY_FORMAT_PLAYLIST_RKYV,
            schema: BINARY_SCHEMA_PLAYLIST,
            payload: snapshot.to_rkyv().unwrap(),
        };
        let decoded = decode_playlist_response(binary).unwrap();
        assert_eq!(
            serde_json::to_value(&decoded).unwrap(),
            serde_json::to_value(&snapshot).unwrap()
        );

        let legacy_entries = vec![
            PlaylistEntry {
                path: "/music/a.flac".into(),
                track: Some(Track {
                    path: "/music/a.flac".into(),
                    title: "A".into(),
                    artist: "Artist".into(),
                    album: "Album".into(),
                    ..Track::default()
                }),
            },
            PlaylistEntry {
                path: "/music/missing.flac".into(),
                track: None,
            },
        ];
        let legacy = RawResponse::Json(serde_json::to_string(&legacy_entries).unwrap());
        let decoded = decode_playlist_response(legacy).unwrap();
        assert_eq!(decoded.len(), 2);
        assert_eq!(decoded.row(0).unwrap().track().unwrap().title(), "A");
        assert!(decoded.row(1).unwrap().track().is_none());

        let mismatch = decode_playlist_response(RawResponse::Binary {
            format: 99,
            schema: BINARY_SCHEMA_PLAYLIST,
            payload: snapshot.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(mismatch.to_string().contains("不支持的歌单快照格式"));
    }

    fn sample_organize_plan() -> OrganizePlan {
        let source = std::path::Path::new("music")
            .join("Artist")
            .join("Album")
            .to_string_lossy()
            .into_owned();
        let target = std::path::Path::new("music")
            .join("人声")
            .join("Artist")
            .join("Album")
            .to_string_lossy()
            .into_owned();
        OrganizePlan {
            mode: crate::api::dto::OrganizeMode::Album,
            token: "token-1".into(),
            entries: vec![crate::api::dto::OrganizePlanEntry {
                source,
                target,
                action: crate::api::dto::OrganizeAction::Move,
                class: Some(VocalClass::Vocal),
                category: "人声".into(),
                tracks: 2,
                bytes: 100,
                companions: Vec::new(),
                reason: None,
                reason_code: None,
            }],
            entries_total: 1,
            entries_truncated: false,
            summary: crate::api::dto::OrganizeSummary {
                movable: 1,
                files: 2,
                tracks: 2,
                bytes: 100,
                ..Default::default()
            },
            required_bytes: 100,
            available_bytes: Some(1000),
            space_ok: true,
            space_error: None,
        }
    }

    #[test]
    fn organize_plan_result_accepts_rkyv_and_json_fallback() {
        let plan = sample_organize_plan();
        let binary = RawResponse::Binary {
            format: BINARY_FORMAT_ORGANIZE_PLAN_RKYV,
            schema: BINARY_SCHEMA_ORGANIZE_PLAN,
            payload: plan.to_rkyv().unwrap(),
        };
        let decoded = decode_organize_plan_response(binary).unwrap();
        assert_eq!(
            serde_json::to_value(decoded).unwrap(),
            serde_json::to_value(&plan).unwrap()
        );
        let json = RawResponse::Json(serde_json::to_string(&plan).unwrap());
        let decoded = decode_organize_plan_response(json).unwrap();
        assert_eq!(
            serde_json::to_value(decoded).unwrap(),
            serde_json::to_value(&plan).unwrap()
        );
        let wrong_format = decode_organize_plan_response(RawResponse::Binary {
            format: 99,
            schema: BINARY_SCHEMA_ORGANIZE_PLAN,
            payload: plan.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(wrong_format.to_string().contains("不支持的整理计划格式"));
        let wrong_schema = decode_organize_plan_response(RawResponse::Binary {
            format: BINARY_FORMAT_ORGANIZE_PLAN_RKYV,
            schema: BINARY_SCHEMA_ORGANIZE_PLAN + 1,
            payload: plan.to_rkyv().unwrap(),
        })
        .unwrap_err();
        assert!(wrong_schema.to_string().contains("整理计划版本不一致"));
        let bytes = plan.to_rkyv().unwrap();
        let damaged = decode_organize_plan_response(RawResponse::Binary {
            format: BINARY_FORMAT_ORGANIZE_PLAN_RKYV,
            schema: BINARY_SCHEMA_ORGANIZE_PLAN,
            payload: bytes[..bytes.len() / 2].to_vec(),
        });
        assert!(damaged.is_err());
    }

    #[test]
    fn organize_plan_timeout_exceeds_the_normal_request_timeout() {
        assert!(organize_plan_timeout() >= Duration::from_secs(180));
    }

    #[test]
    fn timeout_error_reports_the_timeout_that_was_used() {
        let error = Error::Io(std::io::Error::new(
            std::io::ErrorKind::WouldBlock,
            "timed out",
        ));
        let mapped = map_request_error(error, Duration::from_secs(120));
        assert!(mapped.to_string().contains("120"));
        assert!(mapped.to_string().contains("秒内未返回"));
    }
}
