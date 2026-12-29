use std::path::Path;

use serde_json::{Value, json};

use crate::api::dto::LibrarySnapshot;
use crate::eq::{EqConfig, EqPreset};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::ipc::protocol::{BINARY_FORMAT_QUEUE_RKYV, BINARY_SCHEMA_QUEUE};
use crate::model::{AudioMode, DsdMode, LoopMode, ReplayGainMode, Track, VolumeControl};
use crate::scan;
use crate::spatial::{CrossfeedConfig, CrossfeedPreset, HrtfConfig, SpatialPreset, SpatialState};
use crate::variant::dedupe_tracks_with_index;

use crate::engine::Engine;
use crate::engine::handlers::{bool_param, f64_param, str_param, u64_param};

/// One `player.*` IPC method.
type PlayerRoute = fn(&Engine, Value) -> Result<Value>;

/// The `player.*` surface, as a table instead of one 390-line match.
///
/// The match this replaces measured a cyclomatic complexity of 124, because
/// every arm carries its own parameter parsing and error paths. A route is a
/// small method now: it can be read on its own, and the table is the one place
/// that says which methods exist. Lookup is a linear scan over 32 entries,
/// which is the same work the compiler's match did for a `&str`.
const PLAYER_ROUTES: &[(&str, PlayerRoute)] = &[
    ("player.play", Engine::player_play),
    ("player.play_queue", Engine::player_play_queue),
    ("player.jump", Engine::player_jump),
    ("player.next", Engine::player_next),
    ("player.previous", Engine::player_previous),
    ("player.seek", Engine::player_seek),
    ("player.pause", Engine::player_pause),
    ("player.resume", Engine::player_resume),
    ("player.stop", Engine::player_stop),
    ("player.volume", Engine::player_volume),
    ("player.hardware_volume", Engine::player_hardware_volume),
    ("player.state", Engine::player_state),
    ("player.level", Engine::player_level),
    ("player.spectrum", Engine::player_spectrum),
    ("player.loop", Engine::player_loop),
    ("player.crossfade", Engine::player_crossfade),
    ("player.crossfeed", Engine::player_crossfeed),
    ("player.audio_mode", Engine::player_audio_mode),
    ("player.dsd", Engine::player_dsd),
    ("player.dsd.max", Engine::player_dsd_max),
    ("player.dsd.convert", Engine::player_dsd_convert),
    ("player.replaygain", Engine::player_replaygain),
    ("player.replaygain.target", Engine::player_replaygain_target),
    ("player.loudness", Engine::player_loudness),
    ("player.loudness.get", Engine::player_loudness_get),
    ("player.eq", Engine::player_eq),
    ("player.eq.get", Engine::player_eq_get),
    ("player.eq.set", Engine::player_eq_set),
    ("player.eq.import", Engine::player_eq_import),
    ("player.eq.preset.list", Engine::player_eq_preset_list),
    ("player.eq.preset.save", Engine::player_eq_preset_save),
    ("player.eq.preset.load", Engine::player_eq_preset_load),
    ("player.eq.preset.delete", Engine::player_eq_preset_delete),
    ("player.spatial", Engine::player_spatial),
    ("player.spatial.get", Engine::player_spatial_get),
    ("player.spatial.set", Engine::player_spatial_set),
    ("player.spatial.ir.load", Engine::player_spatial_ir_load),
    ("player.spatial.hrtf.load", Engine::player_spatial_hrtf_load),
    (
        "player.spatial.preset.list",
        Engine::player_spatial_preset_list,
    ),
    (
        "player.spatial.preset.save",
        Engine::player_spatial_preset_save,
    ),
    (
        "player.spatial.preset.load",
        Engine::player_spatial_preset_load,
    ),
    (
        "player.spatial.preset.delete",
        Engine::player_spatial_preset_delete,
    ),
];

impl Engine {
    pub(crate) fn handle_player(&self, method: &str, params: Value) -> Result<Reply> {
        if method == "player.queue" {
            return self.player_queue_reply(params);
        }
        let route = PLAYER_ROUTES
            .iter()
            .find_map(|(name, route)| (*name == method).then_some(*route))
            .ok_or_else(|| Error::Ipc(format!("unknown method: {method}")))?;

        route(self, params).map(Reply::from)
    }

    fn player_play(&self, params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        let track = self.resolve_track(&params)?;
        let path = track.path.clone();

        // A whole-file album reached by its media path plays as its CUE spans,
        // so `ctl play album.wv` behaves like opening the album in the wall.
        if track.media_path.is_none() && !track.is_reference() {
            let spans = self.db.spans_for_media(&path)?;
            if !spans.is_empty() {
                let tracks = spans.len();
                self.player.play_queue(spans, 0)?;
                return Ok(json!({ "ok": true, "path": path, "tracks": tracks }));
            }
        }

        self.player.load(track)?;
        Ok(json!({ "ok": true, "path": path }))
    }

    fn player_play_queue(&self, params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        let paths: Vec<String> = params
            .get("paths")
            .and_then(Value::as_array)
            .map(|paths| {
                paths
                    .iter()
                    .filter_map(|path| path.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        let index = u64_param(&params, "index").unwrap_or(0) as usize;
        let tracks = self.resolve_paths(&paths)?;
        // A collapsed variant can move the selected song's queue slot; dedupe
        // maps the index to the surviving slot of that same logical song.
        let (tracks, index) = dedupe_tracks_with_index(tracks, index);
        if tracks.is_empty() {
            return Err(Error::Other("no playable tracks".into()));
        }
        self.player.play_queue(tracks, index)?;
        Ok(json!({ "ok": true, "index": index }))
    }

    fn player_queue_reply(&self, params: Value) -> Result<Reply> {
        let queue = self.player.queue();
        if params.get("format").and_then(Value::as_str) == Some("rkyv") {
            let snapshot = LibrarySnapshot::from_tracks(queue);
            let payload = snapshot.to_rkyv()?;
            return Ok(Reply::binary(
                BINARY_FORMAT_QUEUE_RKYV,
                BINARY_SCHEMA_QUEUE,
                payload,
            ));
        }
        Reply::typed(&queue)
    }

    fn player_jump(&self, params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        let index = u64_param(&params, "index")
            .ok_or_else(|| Error::Other("missing queue index".into()))?
            as usize;
        self.player.jump_to(index)?;
        Ok(json!({ "ok": true, "index": index }))
    }

    fn player_next(&self, _params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        self.player.next()?;
        Ok(json!({ "ok": true }))
    }

    fn player_previous(&self, _params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        self.player.previous()?;
        Ok(json!({ "ok": true }))
    }

    fn player_seek(&self, params: Value) -> Result<Value> {
        let position_ms = u64_param(&params, "position_ms").unwrap_or(0);
        self.player.seek(position_ms)?;
        Ok(json!({ "ok": true, "position_ms": position_ms }))
    }

    fn player_pause(&self, _params: Value) -> Result<Value> {
        self.player.pause()?;
        Ok(json!({ "ok": true }))
    }

    fn player_resume(&self, _params: Value) -> Result<Value> {
        self.reject_playback_while_files_busy()?;
        self.player.resume()?;
        Ok(json!({ "ok": true }))
    }

    fn player_stop(&self, _params: Value) -> Result<Value> {
        self.player.stop()?;
        Ok(json!({ "ok": true }))
    }

    fn player_volume(&self, params: Value) -> Result<Value> {
        let volume = f64_param(&params, "volume").unwrap_or(0.7) as f32;
        let persist = params
            .get("persist")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player.set_volume(volume)?;

        if persist {
            // The control that actually moved owns the persisted value: the
            // software volume in normal modes, or this device's hardware level
            // in bit-perfect/native playback.
            let state = self.player.state();
            let volume = volume.clamp(0.0, 1.0);
            let mut config = self
                .config
                .lock()
                .map_err(|_| Error::Other("config lock poisoned".into()))?;
            match state.effective_volume_control() {
                VolumeControl::Software => config.volume = volume,
                VolumeControl::Hardware => {
                    if let Some(key) = self.player.hardware_key() {
                        config.hardware_volumes.insert(key, volume);
                    }
                    // Keep the legacy scalar populated for older builds.
                    config.hardware_volume = Some(volume);
                }
                VolumeControl::Unavailable => {}
            }
            config.save()?;
        }

        Ok(json!({ "ok": true, "volume": volume.clamp(0.0, 1.0) }))
    }

    fn player_hardware_volume(&self, params: Value) -> Result<Value> {
        let volume = f64_param(&params, "volume").unwrap_or(0.0) as f32;
        let persist = params
            .get("persist")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.player.set_hardware_volume(volume)?;

        if persist {
            let volume = volume.clamp(0.0, 1.0);
            let mut config = self
                .config
                .lock()
                .map_err(|_| Error::Other("config lock poisoned".into()))?;
            if let Some(key) = self.player.hardware_key() {
                config.hardware_volumes.insert(key, volume);
            }
            config.hardware_volume = Some(volume);
            config.save()?;
        }

        Ok(json!({ "ok": true, "volume": volume.clamp(0.0, 1.0) }))
    }

    fn player_state(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(self.player.state())?)
    }

    fn player_level(&self, _params: Value) -> Result<Value> {
        Ok(json!({ "level": self.player.level() }))
    }

    fn player_spectrum(&self, _params: Value) -> Result<Value> {
        let response = match self.player.state().track {
            Some(track) => self.spectrum.request(&track),
            None => crate::spectrum::SpectrumResponse {
                status: crate::spectrum::SpectrumStatus::Unavailable,
                key: None,
                bands: Vec::new(),
                coverage_ms: 0,
                message: None,
            },
        };
        Ok(serde_json::to_value(response)?)
    }

    fn player_loop(&self, params: Value) -> Result<Value> {
        let mode = match str_param(&params, "mode") {
            Some("all") => LoopMode::All,
            Some("one") => LoopMode::One,
            _ => LoopMode::Off,
        };
        self.player.set_loop(mode)?;
        Ok(json!({ "ok": true, "mode": mode }))
    }

    fn player_crossfade(&self, params: Value) -> Result<Value> {
        let crossfade_ms = u64_param(&params, "crossfade_ms").unwrap_or(0).min(30_000);
        self.player.set_crossfade(crossfade_ms)?;
        Ok(json!({ "ok": true, "crossfade_ms": crossfade_ms }))
    }

    /// Legacy toolbar/CLI entry point. Crossfeed now lives inside the spatial
    /// stage; selecting a non-off preset enables the stage so the button keeps
    /// its old audible meaning, and the old config field is gone.
    fn player_crossfeed(&self, params: Value) -> Result<Value> {
        let preset = str_param(&params, "mode")
            .and_then(CrossfeedPreset::parse)
            .unwrap_or(CrossfeedPreset::Off);
        let mut spatial = self.config_lock()?.spatial.clone();
        let mut preset_config = self.player.spatial_runtime().1;
        preset_config.crossfeed = CrossfeedConfig::with_preset(preset);
        preset_config
            .validate()
            .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
        let enabled = spatial.enabled || preset != CrossfeedPreset::Off;
        spatial.enabled = enabled;
        spatial.preset = preset_config.clone();
        self.player.set_spatial(enabled, Some(preset_config))?;
        self.update_config(|config| config.spatial = spatial)?;
        Ok(json!({ "ok": true, "mode": preset }))
    }

    fn player_audio_mode(&self, params: Value) -> Result<Value> {
        let mode = str_param(&params, "mode")
            .and_then(AudioMode::parse)
            .ok_or_else(|| Error::Other("unknown audio mode".into()))?;
        self.player.set_audio_mode(mode)?;
        self.update_config(|config| config.audio_mode = mode)?;
        Ok(json!({ "ok": true, "mode": mode, "label": mode.as_str() }))
    }

    fn player_dsd(&self, params: Value) -> Result<Value> {
        let mode = match str_param(&params, "mode") {
            Some("pcm") => DsdMode::Pcm,
            Some("native") => DsdMode::Native,
            Some("dop") => DsdMode::Dop,
            _ => DsdMode::Auto,
        };
        self.player.set_dsd_mode(mode)?;
        self.update_config(|config| config.dsd_mode = mode)?;
        Ok(json!({ "ok": true, "mode": mode }))
    }

    /// Sets (or reads) the ceiling the native DSD path may use.
    ///
    /// Only the multiples of 44.1 kHz the readers accept are valid; a value in
    /// between would silently change which files go native, so it is rejected.
    fn player_dsd_max(&self, params: Value) -> Result<Value> {
        if let Some(value) = params.get("max").and_then(Value::as_u64) {
            self.player.set_dsd_max(value as u32)?;
            self.update_config(|config| config.dsd_max = value as u32)?;
        }

        Ok(json!({ "ok": true, "max": self.player.state().dsd_max }))
    }

    /// Enables or disables down-converting an over-limit DSD file.
    fn player_dsd_convert(&self, params: Value) -> Result<Value> {
        let enabled = params
            .get("enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        self.player.set_dsd_convert(enabled)?;
        self.update_config(|config| config.dsd_convert = enabled)?;

        Ok(json!({ "ok": true, "enabled": enabled }))
    }

    fn player_replaygain(&self, params: Value) -> Result<Value> {
        let mode = match str_param(&params, "mode") {
            Some("track") => ReplayGainMode::Track,
            Some("album") => ReplayGainMode::Album,
            _ => ReplayGainMode::Off,
        };
        self.player.set_replaygain_mode(mode)?;
        self.update_config(|config| config.replaygain_mode = mode)?;
        Ok(json!({ "ok": true, "mode": mode }))
    }

    /// The player is retargeted with the requested value; `config.json` keeps
    /// the clamped one, so a restart applies what the reply reported.
    fn player_replaygain_target(&self, params: Value) -> Result<Value> {
        let lufs =
            f64_param(&params, "lufs").unwrap_or(crate::replaygain::R128_TARGET_LUFS as f64) as f32;
        self.player.set_replaygain_target(lufs)?;

        let clamped = lufs.clamp(-30.0, -10.0);
        self.update_config(|config| config.replaygain_target_lufs = clamped)?;
        Ok(json!({ "ok": true, "lufs": clamped }))
    }

    /// Reads back the sanitized value, so the caller sees what was stored
    /// rather than what it asked for.
    fn player_loudness(&self, params: Value) -> Result<Value> {
        let loudness = {
            let mut config = self.config_lock()?;

            if let Some(enabled) = bool_param(&params, "enabled") {
                config.equal_loudness.enabled = enabled;
            }
            if let Some(amount) = f64_param(&params, "amount") {
                config.equal_loudness.amount = amount as f32;
            }

            config.equal_loudness = config.equal_loudness.sanitized();
            config.save()?;
            config.equal_loudness
        };

        self.player.set_equal_loudness(loudness)?;
        Ok(json!(loudness))
    }

    fn player_loudness_get(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.config_lock()?.equal_loudness))
    }

    fn player_eq(&self, params: Value) -> Result<Value> {
        let enabled = bool_param(&params, "enabled").unwrap_or(false);
        self.player.set_eq(enabled, None)?;
        self.update_config(|config| config.eq.enabled = enabled)?;
        Ok(json!({ "ok": true, "enabled": enabled }))
    }

    fn player_eq_get(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.eq_state()?))
    }

    fn player_eq_set(&self, params: Value) -> Result<Value> {
        let preset = eq_preset_from_params(&params)?;
        let enabled = bool_param(&params, "enabled").unwrap_or(true);
        let persist = bool_param(&params, "persist").unwrap_or(true);

        self.player.set_eq(enabled, Some(preset.clone()))?;

        if persist {
            self.update_config(|config| {
                config.eq.enabled = enabled;
                config.eq.preset = preset;
            })?;
        }

        Ok(json!({ "ok": true, "enabled": enabled }))
    }

    fn player_eq_import(&self, params: Value) -> Result<Value> {
        let path = str_param(&params, "path").ok_or_else(|| Error::Other("missing path".into()))?;
        let text = std::fs::read_to_string(path)?;
        let name = str_param(&params, "name")
            .map(str::to_string)
            .unwrap_or_else(|| imported_preset_name(path));
        let preset = EqPreset::from_autoeq(&text, name.clone(), self.player.output_rate() as f32)
            .map_err(|error| Error::Other(format!("import EQ: {error}")))?;

        self.player.set_eq(true, Some(preset.clone()))?;
        self.update_config(|config| {
            config.eq.enabled = true;
            config.eq.preset = preset;
        })?;

        Ok(json!({
            "ok": true,
            "enabled": true,
            "preset": name,
        }))
    }

    fn player_eq_preset_list(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.eq_state()?))
    }

    fn player_eq_preset_save(&self, params: Value) -> Result<Value> {
        let preset = eq_preset_from_params(&params)?;
        let name = preset.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Other("preset name is empty".into()));
        }

        {
            let mut config = self.config_lock()?;
            if let Some(slot) = config.eq.saved.iter_mut().find(|saved| saved.name == name) {
                *slot = preset;
            } else {
                config.eq.saved.push(preset);
            }
            config.save()?;
        }

        Ok(json!(self.eq_state()?))
    }

    fn player_eq_preset_load(&self, params: Value) -> Result<Value> {
        let name =
            str_param(&params, "name").ok_or_else(|| Error::Other("missing preset name".into()))?;
        let preset = {
            let config = self.config_lock()?;
            config
                .eq
                .saved
                .iter()
                .find(|saved| saved.name == name)
                .cloned()
        }
        .ok_or_else(|| Error::Other(format!("unknown preset: {name}")))?;

        let spatial_binding = preset.spatial_preset.clone();
        preset
            .validate()
            .map_err(|error| Error::Other(format!("invalid EQ preset: {error}")))?;
        self.player.set_eq(true, Some(preset.clone()))?;

        {
            let mut config = self.config_lock()?;
            config.eq.enabled = true;
            config.eq.preset = preset;
            config.save()?;
        }

        // An optional bound spatial preset loads together with the EQ preset.
        // A stale binding must not break the EQ load: keep the current spatial
        // configuration and leave a warning for the caller/log.
        if let Some(name) = spatial_binding {
            self.apply_bound_spatial_preset(&name);
        }

        Ok(json!(self.eq_state()?))
    }

    /// Applies a spatial preset referenced by an EQ preset binding. Missing or
    /// invalid targets are ignored so loading the EQ preset still succeeds.
    fn apply_bound_spatial_preset(&self, name: &str) {
        let spatial_preset = match self.config_lock() {
            Ok(config) => config
                .spatial
                .saved
                .iter()
                .find(|saved| saved.name == name)
                .cloned(),
            Err(error) => {
                tracing::warn!("spatial binding: cannot read config: {error}");
                return;
            }
        };
        let Some(spatial_preset) = spatial_preset else {
            tracing::warn!("spatial binding: preset not found: {name}");
            return;
        };
        if let Err(error) = spatial_preset.validate() {
            tracing::warn!("spatial binding: invalid preset {name}: {error}");
            return;
        }
        if let Err(error) = self.player.set_spatial(true, Some(spatial_preset.clone())) {
            tracing::warn!("spatial binding: cannot apply {name}: {error}");
            return;
        }
        match self.config_lock() {
            Ok(mut config) => {
                config.spatial.enabled = true;
                config.spatial.preset = spatial_preset;
                if let Err(error) = config.save() {
                    tracing::warn!("spatial binding: cannot save config: {error}");
                }
            }
            Err(error) => tracing::warn!("spatial binding: cannot save config: {error}"),
        }
    }

    fn player_eq_preset_delete(&self, params: Value) -> Result<Value> {
        let name =
            str_param(&params, "name").ok_or_else(|| Error::Other("missing preset name".into()))?;

        {
            let mut config = self.config_lock()?;
            let before = config.eq.saved.len();
            config.eq.saved.retain(|saved| saved.name != name);
            if config.eq.saved.len() == before {
                return Err(Error::Other(format!("unknown preset: {name}")));
            }
            config.save()?;
        }

        Ok(json!(self.eq_state()?))
    }

    fn player_spatial(&self, params: Value) -> Result<Value> {
        let enabled = bool_param(&params, "enabled").unwrap_or(false);
        self.player.set_spatial(enabled, None)?;
        self.update_config(|config| config.spatial.enabled = enabled)?;
        Ok(json!({ "ok": true, "enabled": enabled }))
    }

    fn player_spatial_get(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_set(&self, params: Value) -> Result<Value> {
        let preset = spatial_preset_from_params(&params)?;
        let enabled = bool_param(&params, "enabled").unwrap_or(true);
        let persist = bool_param(&params, "persist").unwrap_or(true);

        self.player.set_spatial(enabled, Some(preset.clone()))?;

        if persist {
            self.update_config(|config| {
                config.spatial.enabled = enabled;
                config.spatial.preset = preset;
            })?;
        }

        Ok(json!({ "ok": true, "enabled": enabled }))
    }

    fn player_spatial_ir_load(&self, params: Value) -> Result<Value> {
        let path = str_param(&params, "path")
            .filter(|path| !path.trim().is_empty())
            .ok_or_else(|| Error::Other("missing IR path".into()))?;
        let persist = bool_param(&params, "persist").unwrap_or(true);

        self.player
            .load_spatial_ir(path)
            .map_err(|error| Error::Other(error.to_string()))?;

        let (enabled, mut preset) = self.player.spatial_runtime();
        let convolution = preset.convolution.get_or_insert_with(Default::default);
        convolution.ir_path = path.to_string();
        convolution.enabled = true;
        preset
            .validate()
            .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
        self.player.set_spatial(enabled, Some(preset.clone()))?;

        if persist {
            self.update_config(|config| {
                config.spatial.preset = preset;
            })?;
        }

        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_hrtf_load(&self, params: Value) -> Result<Value> {
        let mut hrtf = hrtf_from_params(&params)?;
        let persist = bool_param(&params, "persist").unwrap_or(true);
        hrtf.enabled = true;
        hrtf.validate()
            .map_err(|error| Error::Other(format!("invalid HRTF config: {error}")))?;

        let (enabled, mut preset) = self.player.spatial_runtime();
        self.player
            .load_spatial_hrtf(&hrtf)
            .map_err(|error| Error::Other(error.to_string()))?;
        preset.hrtf = Some(hrtf);
        preset
            .validate()
            .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
        self.player.set_spatial(enabled, Some(preset.clone()))?;

        if persist {
            self.update_config(|config| {
                config.spatial.preset = preset;
            })?;
        }

        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_preset_list(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_preset_save(&self, params: Value) -> Result<Value> {
        let preset = spatial_preset_from_params(&params)?;
        let name = preset.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Other("spatial preset name is empty".into()));
        }

        {
            let mut config = self.config_lock()?;
            if let Some(slot) = config
                .spatial
                .saved
                .iter_mut()
                .find(|saved| saved.name == name)
            {
                *slot = preset;
            } else {
                config.spatial.saved.push(preset);
            }
            config.save()?;
        }

        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_preset_load(&self, params: Value) -> Result<Value> {
        let name = str_param(&params, "name")
            .ok_or_else(|| Error::Other("missing spatial preset name".into()))?;
        let preset = {
            let config = self.config_lock()?;
            config
                .spatial
                .saved
                .iter()
                .find(|saved| saved.name == name)
                .cloned()
        }
        .ok_or_else(|| Error::Other(format!("unknown spatial preset: {name}")))?;

        preset
            .validate()
            .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
        self.player.set_spatial(true, Some(preset.clone()))?;

        {
            let mut config = self.config_lock()?;
            config.spatial.enabled = true;
            config.spatial.preset = preset;
            config.save()?;
        }

        Ok(json!(self.spatial_state()?))
    }

    fn player_spatial_preset_delete(&self, params: Value) -> Result<Value> {
        let name = str_param(&params, "name")
            .ok_or_else(|| Error::Other("missing spatial preset name".into()))?;

        {
            let mut config = self.config_lock()?;
            let before = config.spatial.saved.len();
            config.spatial.saved.retain(|saved| saved.name != name);
            if config.spatial.saved.len() == before {
                return Err(Error::Other(format!("unknown spatial preset: {name}")));
            }
            config.save()?;
        }

        Ok(json!(self.spatial_state()?))
    }

    /// Applies one edit to `config.json`.
    ///
    /// The arms of the old match each repeated this by hand, and six of them
    /// swallowed a poisoned lock with `if let Ok(..)`, which reported success
    /// while dropping the write. A poisoned lock is a bug, so it is reported
    /// here like the other config writers already did.
    fn update_config(&self, edit: impl FnOnce(&mut crate::config::Config)) -> Result<()> {
        let mut config = self.config_lock()?;
        edit(&mut config);
        config.save()
    }
}

impl Engine {
    pub(crate) fn resolve_track(&self, params: &Value) -> Result<Track> {
        if let Some(id) = params.get("id").and_then(|value| value.as_i64()) {
            return self
                .db
                .get_track(id)?
                .ok_or_else(|| Error::Other(format!("track id {id} not found")));
        }

        let path = params
            .get("path")
            .and_then(|value| value.as_str())
            .ok_or_else(|| Error::Other("missing path or id".into()))?;
        self.resolve_track_path(path)
    }

    /// Tracks are keyed by path; resolving one may index an un-scanned file.
    pub(crate) fn resolve_track_path(&self, path: &str) -> Result<Track> {
        if let Some(track) = self.db.get_track_by_path(path)? {
            if let Some(error) = track.invalid_reference_error() {
                return Err(Error::Other(error));
            }
            return Ok(track);
        }

        let mut track = scan::read_track(Path::new(path), self.scan_options()?)
            .ok_or_else(|| Error::Other(format!("cannot read track: {path}")))?;
        track.id = self.db.upsert_track(&track)?;
        Ok(track)
    }

    /// EQ state for the editor: `saved` and `version` come from `config.json`,
    /// while `enabled` and `preset` come from the live `EqControl`. A preview
    /// (`player.eq.set` with `persist = false`) only changes the latter, and
    /// the UI has to read that back instead of the last saved preset.
    fn eq_state(&self) -> Result<EqConfig> {
        let mut config = self.config_lock()?.eq.clone();
        let (enabled, preset) = self.player.eq_runtime();
        config.enabled = enabled;
        config.preset = preset;
        Ok(config)
    }

    /// Spatial state for the editor: saved presets and version come from
    /// `config.json`, while `enabled` and `preset` come from the live control.
    fn spatial_state(&self) -> Result<SpatialState> {
        let mut config = self.config_lock()?.spatial.clone();
        let (enabled, preset) = self.player.spatial_runtime();
        config.enabled = enabled;
        config.preset = preset;
        Ok(SpatialState {
            config,
            status: self.player.spatial_status(),
        })
    }

    fn resolve_paths(&self, paths: &[String]) -> Result<Vec<Track>> {
        let mut existing = self.db.tracks_by_paths(paths)?;
        let scan_options = self.scan_options()?;
        let mut resolved = Vec::with_capacity(paths.len());

        for path in paths {
            let track = match existing.remove(path) {
                Some(track) => {
                    if let Some(error) = track.invalid_reference_error() {
                        return Err(Error::Other(error));
                    }
                    track
                }
                None => {
                    let Some(mut track) = scan::read_track(Path::new(path), scan_options) else {
                        continue;
                    };
                    track.id = self.db.upsert_track(&track)?;
                    track
                }
            };
            resolved.push(track);
        }

        // A bare media path expands to the spans its CUE sheet defines. Query
        // all candidate media paths under one connection/prepared statement so
        // an ordinary queue does not pay one SQLite round trip per track.
        let media_paths: Vec<String> = resolved
            .iter()
            .filter(|track| track.media_path.is_none() && !track.is_reference())
            .map(|track| track.path.clone())
            .collect();
        let mut spans = self.db.spans_for_media_many(&media_paths)?;
        let mut tracks = Vec::with_capacity(resolved.len());
        for track in resolved {
            if track.media_path.is_none()
                && !track.is_reference()
                && let Some(expanded) = spans.remove(&track.path)
            {
                tracks.extend(expanded);
                continue;
            }
            tracks.push(track);
        }

        Ok(tracks)
    }
}

fn imported_preset_name(path: &str) -> String {
    Path::new(path)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("Imported EQ")
        .to_string()
}

fn eq_preset_from_params(params: &Value) -> Result<EqPreset> {
    let value = params
        .get("preset")
        .cloned()
        .ok_or_else(|| Error::Other("missing preset".into()))?;
    let preset: EqPreset = serde_json::from_value(value)
        .map_err(|error| Error::Other(format!("invalid EQ preset: {error}")))?;
    preset
        .validate()
        .map_err(|error| Error::Other(format!("invalid EQ preset: {error}")))?;
    Ok(preset)
}

fn hrtf_from_params(params: &Value) -> Result<HrtfConfig> {
    let value = params
        .get("hrtf")
        .cloned()
        .ok_or_else(|| Error::Other("missing HRTF config".into()))?;
    let hrtf: HrtfConfig = serde_json::from_value(value)
        .map_err(|error| Error::Other(format!("invalid HRTF config: {error}")))?;
    hrtf.validate()
        .map_err(|error| Error::Other(format!("invalid HRTF config: {error}")))?;
    Ok(hrtf)
}

fn spatial_preset_from_params(params: &Value) -> Result<SpatialPreset> {
    let value = params
        .get("preset")
        .cloned()
        .ok_or_else(|| Error::Other("missing spatial preset".into()))?;
    let preset: SpatialPreset = serde_json::from_value(value)
        .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
    preset
        .validate()
        .map_err(|error| Error::Other(format!("invalid spatial preset: {error}")))?;
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use crate::engine::handlers::player::PLAYER_ROUTES;

    /// A duplicate key would make the later handler unreachable and the table
    /// is the only place the surface is listed, so it is checked directly.
    #[test]
    fn player_routes_are_unique_and_namespaced() {
        let mut names: Vec<&str> = PLAYER_ROUTES.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate player route in {names:?}"
        );
        assert!(
            names.iter().all(|name| name.starts_with("player.")),
            "player route outside the player namespace: {names:?}"
        );
    }
}
