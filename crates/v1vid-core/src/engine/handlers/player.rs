use std::path::Path;

use serde_json::{Value, json};

use crate::eq::{EqConfig, EqPreset};
use crate::error::{Error, Result};
use crate::model::{AudioMode, CrossfeedMode, DsdMode, LoopMode, ReplayGainMode, Track};
use crate::scan;

use crate::engine::Engine;

impl Engine {
    pub(crate) fn handle_player(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "player.play" => {
                let track = self.resolve_track(&params)?;
                let path = track.path.clone();

                // A whole-file album reached by its media path plays as its
                // CUE spans, so `ctl play album.wv` behaves like opening the
                // album in the wall.
                if track.media_path.is_none() {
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
            "player.play_queue" => {
                let paths: Vec<String> = params
                    .get("paths")
                    .and_then(|value| value.as_array())
                    .map(|paths| {
                        paths
                            .iter()
                            .filter_map(|path| path.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                let index = params
                    .get("index")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0) as usize;
                let tracks = self.resolve_paths(&paths)?;
                self.player.play_queue(tracks, index)?;
                Ok(json!({ "ok": true, "index": index }))
            }
            "player.queue" => Ok(serde_json::to_value(self.player.queue())?),
            "player.jump" => {
                let index = params
                    .get("index")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing queue index".into()))?
                    as usize;
                self.player.jump_to(index)?;
                Ok(json!({ "ok": true, "index": index }))
            }
            "player.next" => {
                self.player.next()?;
                Ok(json!({ "ok": true }))
            }
            "player.previous" => {
                self.player.previous()?;
                Ok(json!({ "ok": true }))
            }
            "player.seek" => {
                let position_ms = params
                    .get("position_ms")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0);
                self.player.seek(position_ms)?;
                Ok(json!({ "ok": true, "position_ms": position_ms }))
            }
            "player.loop" => {
                let mode = match params.get("mode").and_then(|value| value.as_str()) {
                    Some("all") => LoopMode::All,
                    Some("one") => LoopMode::One,
                    _ => LoopMode::Off,
                };
                self.player.set_loop(mode)?;
                Ok(json!({ "ok": true, "mode": mode }))
            }
            "player.crossfade" => {
                let crossfade_ms = params
                    .get("crossfade_ms")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0)
                    .min(30_000);
                self.player.set_crossfade(crossfade_ms)?;
                Ok(json!({ "ok": true, "crossfade_ms": crossfade_ms }))
            }
            "player.crossfeed" => {
                let mode = match params.get("mode").and_then(|value| value.as_str()) {
                    Some("weak") => CrossfeedMode::Weak,
                    Some("strong") => CrossfeedMode::Strong,
                    _ => CrossfeedMode::Off,
                };
                self.player.set_crossfeed(mode)?;

                if let Ok(mut config) = self.config.lock() {
                    config.crossfeed = mode;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "mode": mode }))
            }
            "player.eq" => {
                let enabled = params
                    .get("enabled")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                self.player.set_eq(enabled, None)?;

                if let Ok(mut config) = self.config.lock() {
                    config.eq.enabled = enabled;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "enabled": enabled }))
            }
            "player.loudness" => {
                let config = {
                    let mut config = self
                        .config
                        .lock()
                        .map_err(|_| Error::Other("config lock poisoned".into()))?;

                    if let Some(enabled) = params.get("enabled").and_then(|value| value.as_bool()) {
                        config.equal_loudness.enabled = enabled;
                    }
                    if let Some(amount) = params.get("amount").and_then(|value| value.as_f64()) {
                        config.equal_loudness.amount = amount as f32;
                    }

                    config.equal_loudness = config.equal_loudness.sanitized();
                    config.save()?;
                    config.equal_loudness
                };

                self.player.set_equal_loudness(config)?;
                Ok(json!(config))
            }
            "player.loudness.get" => {
                let config = self
                    .config
                    .lock()
                    .map_err(|_| Error::Other("config lock poisoned".into()))?
                    .equal_loudness;
                Ok(json!(config))
            }
            "player.eq.import" => {
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing path".into()))?;
                let text = std::fs::read_to_string(path)?;
                let name = params
                    .get("name")
                    .and_then(|value| value.as_str())
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        Path::new(path)
                            .file_stem()
                            .and_then(|value| value.to_str())
                            .unwrap_or("Imported EQ")
                            .to_string()
                    });
                let preset =
                    EqPreset::from_autoeq(&text, name.clone(), self.player.output_rate() as f32)
                        .map_err(|error| Error::Other(format!("import EQ: {error}")))?;

                self.player.set_eq(true, Some(preset.clone()))?;

                if let Ok(mut config) = self.config.lock() {
                    config.eq.enabled = true;
                    config.eq.preset = preset;
                    config.save()?;
                }

                Ok(json!({
                    "ok": true,
                    "enabled": true,
                    "preset": name,
                }))
            }
            "player.eq.get" => Ok(json!(self.eq_state()?)),
            "player.eq.set" => {
                let preset = eq_preset_from_params(&params)?;
                let enabled = params
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let persist = params
                    .get("persist")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);

                self.player.set_eq(enabled, Some(preset.clone()))?;

                if persist {
                    let mut config = self
                        .config
                        .lock()
                        .map_err(|_| Error::Other("config lock poisoned".into()))?;
                    config.eq.enabled = enabled;
                    config.eq.preset = preset;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "enabled": enabled }))
            }
            "player.eq.preset.list" => Ok(json!(self.eq_state()?)),
            "player.eq.preset.save" => {
                let preset = eq_preset_from_params(&params)?;
                let name = preset.name.trim().to_string();
                if name.is_empty() {
                    return Err(Error::Other("preset name is empty".into()));
                }

                let mut config = self
                    .config
                    .lock()
                    .map_err(|_| Error::Other("config lock poisoned".into()))?;
                if let Some(slot) = config.eq.saved.iter_mut().find(|saved| saved.name == name) {
                    *slot = preset;
                } else {
                    config.eq.saved.push(preset);
                }
                config.save()?;
                drop(config);

                Ok(json!(self.eq_state()?))
            }
            "player.eq.preset.load" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Other("missing preset name".into()))?;
                let preset = {
                    let config = self
                        .config
                        .lock()
                        .map_err(|_| Error::Other("config lock poisoned".into()))?;
                    config
                        .eq
                        .saved
                        .iter()
                        .find(|saved| saved.name == name)
                        .cloned()
                }
                .ok_or_else(|| Error::Other(format!("unknown preset: {name}")))?;

                preset
                    .validate()
                    .map_err(|error| Error::Other(format!("invalid EQ preset: {error}")))?;
                self.player.set_eq(true, Some(preset.clone()))?;

                let mut config = self
                    .config
                    .lock()
                    .map_err(|_| Error::Other("config lock poisoned".into()))?;
                config.eq.enabled = true;
                config.eq.preset = preset;
                config.save()?;
                drop(config);

                Ok(json!(self.eq_state()?))
            }
            "player.eq.preset.delete" => {
                let name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Other("missing preset name".into()))?;
                let mut config = self
                    .config
                    .lock()
                    .map_err(|_| Error::Other("config lock poisoned".into()))?;
                let before = config.eq.saved.len();
                config.eq.saved.retain(|saved| saved.name != name);
                if config.eq.saved.len() == before {
                    return Err(Error::Other(format!("unknown preset: {name}")));
                }
                config.save()?;
                drop(config);

                Ok(json!(self.eq_state()?))
            }
            "player.replaygain.target" => {
                let lufs = params
                    .get("lufs")
                    .and_then(|value| value.as_f64())
                    .unwrap_or(crate::replaygain::R128_TARGET_LUFS as f64)
                    as f32;
                self.player.set_replaygain_target(lufs)?;

                if let Ok(mut config) = self.config.lock() {
                    config.replaygain_target_lufs = lufs.clamp(-30.0, -10.0);
                    config.save()?;
                }

                Ok(json!({ "ok": true, "lufs": lufs.clamp(-30.0, -10.0) }))
            }
            "player.replaygain" => {
                let mode = match params.get("mode").and_then(|value| value.as_str()) {
                    Some("track") => ReplayGainMode::Track,
                    Some("album") => ReplayGainMode::Album,
                    _ => ReplayGainMode::Off,
                };
                self.player.set_replaygain_mode(mode)?;

                if let Ok(mut config) = self.config.lock() {
                    config.replaygain_mode = mode;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "mode": mode }))
            }
            "player.audio_mode" => {
                let mode = params
                    .get("mode")
                    .and_then(|value| value.as_str())
                    .and_then(AudioMode::parse)
                    .ok_or_else(|| Error::Other("unknown audio mode".into()))?;
                self.player.set_audio_mode(mode)?;

                if let Ok(mut config) = self.config.lock() {
                    config.audio_mode = mode;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "mode": mode, "label": mode.as_str() }))
            }
            "player.dsd" => {
                let mode = match params.get("mode").and_then(|value| value.as_str()) {
                    Some("pcm") => DsdMode::Pcm,
                    Some("native") => DsdMode::Native,
                    Some("dop") => DsdMode::Dop,
                    _ => DsdMode::Auto,
                };
                self.player.set_dsd_mode(mode)?;

                if let Ok(mut config) = self.config.lock() {
                    config.dsd_mode = mode;
                    config.save()?;
                }

                Ok(json!({ "ok": true, "mode": mode }))
            }
            "player.pause" => {
                self.player.pause()?;
                Ok(json!({ "ok": true }))
            }
            "player.resume" => {
                self.player.resume()?;
                Ok(json!({ "ok": true }))
            }
            "player.stop" => {
                self.player.stop()?;
                Ok(json!({ "ok": true }))
            }
            "player.state" => Ok(serde_json::to_value(self.player.state())?),
            "player.level" => Ok(serde_json::json!({ "level": self.player.level() })),
            "player.spectrum" => {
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
            "player.volume" => {
                let volume = params
                    .get("volume")
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.7) as f32;
                self.player.set_volume(volume)?;
                Ok(json!({ "ok": true, "volume": volume.clamp(0.0, 1.0) }))
            }
            "player.hardware_volume" => {
                let volume = params
                    .get("volume")
                    .and_then(|value| value.as_f64())
                    .unwrap_or(0.0) as f32;
                self.player.set_hardware_volume(volume)?;
                Ok(json!({ "ok": true, "volume": volume.clamp(0.0, 1.0) }))
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}

impl Engine {
    fn resolve_track(&self, params: &Value) -> Result<Track> {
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

        if let Some(track) = self.db.get_track_by_path(path)? {
            return Ok(track);
        }

        let track = scan::read_track(Path::new(path))
            .ok_or_else(|| Error::Other(format!("cannot read track: {path}")))?;
        let id = self.db.upsert_track(&track)?;
        self.db
            .get_track(id)?
            .ok_or_else(|| Error::Other(format!("track id {id} disappeared")))
    }

    /// EQ state for the editor: `saved` and `version` come from `config.json`,
    /// while `enabled` and `preset` come from the live `EqControl`. A preview
    /// (`player.eq.set` with `persist = false`) only changes the latter, and
    /// the UI has to read that back instead of the last saved preset.
    fn eq_state(&self) -> Result<EqConfig> {
        let mut config = self
            .config
            .lock()
            .map_err(|_| Error::Other("config lock poisoned".into()))?
            .eq
            .clone();
        let (enabled, preset) = self.player.eq_runtime();
        config.enabled = enabled;
        config.preset = preset;
        Ok(config)
    }

    fn resolve_paths(&self, paths: &[String]) -> Result<Vec<Track>> {
        let mut tracks = Vec::with_capacity(paths.len());

        for path in paths {
            let track = match self.db.get_track_by_path(path)? {
                Some(track) => track,
                None => {
                    let Some(track) = scan::read_track(Path::new(path)) else {
                        continue;
                    };
                    let id = self.db.upsert_track(&track)?;
                    match self.db.get_track(id)? {
                        Some(track) => track,
                        None => continue,
                    }
                }
            };

            // A bare media path expands to the spans its CUE sheet defines.
            if track.media_path.is_none() {
                let spans = self.db.spans_for_media(&track.path)?;
                if !spans.is_empty() {
                    tracks.extend(spans);
                    continue;
                }
            }

            tracks.push(track);
        }

        Ok(tracks)
    }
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
