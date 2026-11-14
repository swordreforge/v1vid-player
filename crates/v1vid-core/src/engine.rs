use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::analysis::AnalysisJob;
use crate::config::Config;
use crate::db::Db;
use crate::eq::EqPreset;
use crate::error::{Error, Result};
use crate::lyrics::{self, LyricDoc};
use crate::model::{
    CrossfeedMode, DsdMode, LoopMode, LyricsLayer, PlaybackStatus, ReplayGainMode, Track,
};
use crate::paths;
use crate::player::Player;
use crate::scan;

pub struct Engine {
    pub db: Arc<Db>,
    pub config: Arc<Mutex<Config>>,
    pub player: Player,
    analysis: Arc<AnalysisJob>,
    lyrics_cache: Mutex<HashMap<String, LyricDoc>>,
}

impl Engine {
    pub fn new() -> Result<Self> {
        let config = Config::load();
        let db = Db::open(&paths::db_path())?;
        let player = Player::new()?;
        player.set_dsd_mode(config.dsd_mode)?;
        player.set_eq(config.eq.enabled, Some(config.eq.preset.clone()))?;
        player.set_replaygain_mode(config.replaygain_mode)?;
        player.set_replaygain_target(config.replaygain_target_lufs)?;
        player.set_crossfeed(config.crossfeed)?;

        Ok(Self {
            db: Arc::new(db),
            config: Arc::new(Mutex::new(config)),
            player,
            analysis: AnalysisJob::new(),
            lyrics_cache: Mutex::new(HashMap::new()),
        })
    }

    pub fn dispatch(&self, method: &str, params: Value) -> Result<Value> {
        match method {
            "ping" => Ok(json!("pong")),

            "library.list" => Ok(serde_json::to_value(self.db.list_tracks()?)?),
            "library.search" => {
                let query = params
                    .get("query")
                    .and_then(|value| value.as_str())
                    .unwrap_or_default();
                Ok(serde_json::to_value(self.db.search(query)?)?)
            }
            "library.scan" => {
                let roots = self
                    .config
                    .lock()
                    .map(|config| config.music_roots.clone())
                    .unwrap_or_default();
                let report = scan::scan_roots(&roots, &self.db)?;
                Ok(serde_json::to_value(report)?)
            }
            "library.analyze" => {
                let force = params
                    .get("force")
                    .and_then(|value| value.as_bool())
                    .unwrap_or(false);
                let started = self.analysis.start(self.db.clone(), force);
                Ok(json!({
                    "started": started,
                    "status": self.analysis.status(),
                }))
            }
            "library.analyze.status" => Ok(json!(self.analysis.status())),
            "library.roots" => {
                let roots = self
                    .config
                    .lock()
                    .map(|config| config.music_roots.clone())
                    .unwrap_or_default();
                Ok(serde_json::to_value(roots)?)
            }

            "player.play" => {
                let track = self.resolve_track(&params)?;
                let path = track.path.clone();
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
                let preset = EqPreset::from_autoeq(&text, name.clone())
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
            "lyrics.layer" => {
                let layer = match params.get("layer").and_then(|value| value.as_str()) {
                    Some("background") => LyricsLayer::Background,
                    _ => LyricsLayer::Overlay,
                };

                if let Ok(mut config) = self.config.lock() {
                    config.lyrics_layer = layer;
                    config.save()?;
                }

                Ok(json!({
                    "ok": true,
                    "layer": match layer {
                        LyricsLayer::Background => "background",
                        LyricsLayer::Overlay => "overlay",
                    },
                    "restart_required": true,
                }))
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
            "player.dsd" => {
                let mode = match params.get("mode").and_then(|value| value.as_str()) {
                    Some("pcm") => DsdMode::Pcm,
                    Some("native") => DsdMode::Native,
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

            "lyrics.get" => {
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing path".into()))?;
                let doc = self.lyrics_for(path);
                Ok(serde_json::to_value(doc)?)
            }

            "dac.status" => Ok(serde_json::to_value(crate::dac::read_status()?)?),
            "dac.balance" => {
                let left = params
                    .get("left")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC balance left".into()))?;
                let right = params
                    .get("right")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC balance right".into()))?;
                let left = u8::try_from(left)
                    .map_err(|_| Error::Other("DAC balance left out of range".into()))?;
                let right = u8::try_from(right)
                    .map_err(|_| Error::Other("DAC balance right out of range".into()))?;

                if self.player.state().status != PlaybackStatus::Stopped {
                    return Err(Error::Other(
                        "stop playback before changing DAC hardware settings".into(),
                    ));
                }

                Ok(serde_json::to_value(crate::dac::write_balance(
                    left, right,
                )?)?)
            }
            "dac.set" => {
                let field = params
                    .get("field")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing DAC field".into()))?;
                let value = params
                    .get("value")
                    .and_then(|value| value.as_u64())
                    .ok_or_else(|| Error::Other("missing DAC value".into()))?;
                let value = u8::try_from(value)
                    .map_err(|_| Error::Other("DAC value out of range".into()))?;

                if self.player.state().status != PlaybackStatus::Stopped {
                    return Err(Error::Other(
                        "stop playback before changing DAC hardware settings".into(),
                    ));
                }

                Ok(serde_json::to_value(crate::dac::write(field, value)?)?)
            }

            "playlist.list" => {
                let playlists: Vec<Value> = self
                    .db
                    .list_playlists()?
                    .into_iter()
                    .map(|(id, name, count)| json!({ "id": id, "name": name, "count": count }))
                    .collect();
                Ok(Value::Array(playlists))
            }
            "playlist.create" => {
                let name = playlist_name(&params)?;
                let id = self.db.create_playlist(name)?;
                Ok(json!({ "ok": true, "id": id }))
            }
            "playlist.rename" => {
                let id = playlist_id(&params)?;
                let name = playlist_name(&params)?;
                if !self.db.rename_playlist(id, name)? {
                    return Err(Error::Other(format!("playlist {id} not found")));
                }
                Ok(json!({ "ok": true }))
            }
            "playlist.delete" => {
                let id = playlist_id(&params)?;
                if !self.db.delete_playlist(id)? {
                    return Err(Error::Other(format!("playlist {id} not found")));
                }
                Ok(json!({ "ok": true }))
            }
            "playlist.get" => {
                let id = playlist_id(&params)?;
                let items: Vec<Value> = self
                    .db
                    .playlist_items(id)?
                    .into_iter()
                    .map(|(path, track)| json!({ "path": path, "track": track }))
                    .collect();
                Ok(Value::Array(items))
            }
            "playlist.save_queue" => {
                let name = playlist_name(&params)?;
                let paths: Vec<String> = self
                    .player
                    .queue()
                    .into_iter()
                    .map(|track| track.path)
                    .collect();
                if paths.is_empty() {
                    return Err(Error::Other("queue is empty".into()));
                }
                let id = self.db.create_playlist(name)?;
                self.db.set_playlist_items(id, &paths)?;
                Ok(json!({ "ok": true, "id": id, "count": paths.len() }))
            }
            "playlist.add_item" => {
                let id = playlist_id(&params)?;
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing track path".into()))?;
                let added = self.db.append_playlist_item(id, path)?;
                Ok(json!({ "ok": true, "id": id, "added": added }))
            }
            "playlist.remove_item" => {
                let id = playlist_id(&params)?;
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing track path".into()))?;
                let removed = self.db.remove_playlist_item(id, path)?;
                Ok(json!({ "ok": true, "removed": removed }))
            }
            "playlist.set_items" => {
                let id = playlist_id(&params)?;
                let paths = string_array(&params, "paths");
                self.db.set_playlist_items(id, &paths)?;
                Ok(json!({ "ok": true, "count": paths.len() }))
            }
            "playlist.play" => {
                let id = playlist_id(&params)?;
                let index = params
                    .get("index")
                    .and_then(|value| value.as_u64())
                    .unwrap_or(0) as usize;
                // `index` is a stored position, as the UI shows it. Missing files
                // are skipped; playback starts at the first playable entry at or
                // after `index`, or at the first playable entry if there is none.
                let (tracks, start) = playable_from(self.db.playlist_items(id)?, index);
                if tracks.is_empty() {
                    return Err(Error::Other(format!(
                        "playlist {id} has no playable tracks"
                    )));
                }
                self.player.play_queue(tracks, start)?;
                Ok(json!({ "ok": true, "index": start }))
            }

            "app.version" => Ok(json!(env!("CARGO_PKG_VERSION"))),
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }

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

    fn resolve_paths(&self, paths: &[String]) -> Result<Vec<Track>> {
        let mut tracks = Vec::with_capacity(paths.len());

        for path in paths {
            if let Some(track) = self.db.get_track_by_path(path)? {
                tracks.push(track);
                continue;
            }

            if let Some(track) = scan::read_track(Path::new(path)) {
                let id = self.db.upsert_track(&track)?;
                if let Some(track) = self.db.get_track(id)? {
                    tracks.push(track);
                }
            }
        }

        Ok(tracks)
    }

    fn lyrics_for(&self, path: &str) -> Option<LyricDoc> {
        if let Ok(cache) = self.lyrics_cache.lock()
            && let Some(doc) = cache.get(path)
        {
            return Some(doc.clone());
        }

        let doc = lyrics::load_for_track(Path::new(path)).or_else(|| self.online_lyrics_for(path));

        if let (Some(doc), Ok(mut cache)) = (doc.as_ref(), self.lyrics_cache.lock()) {
            cache.insert(path.to_string(), doc.clone());
        }

        doc
    }

    fn online_lyrics_for(&self, path: &str) -> Option<LyricDoc> {
        let cache_file = paths::lyrics_cache_dir().join(format!("{:016x}.json", cache_key(path)));

        if let Ok(text) = std::fs::read_to_string(&cache_file)
            && let Ok(doc) = serde_json::from_str::<LyricDoc>(&text)
        {
            return Some(doc);
        }

        let track = self.db.get_track_by_path(path).ok().flatten()?;
        let online = match crate::online_lyrics::fetch_for_track(&track) {
            Ok(found) => found?,
            Err(error) => {
                tracing::warn!("online lyrics for {}: {error}", track.path);
                return None;
            }
        };

        if let Ok(text) = serde_json::to_string(&online.doc) {
            let _ = std::fs::create_dir_all(paths::lyrics_cache_dir());
            let _ = std::fs::write(&cache_file, text);
        }

        tracing::info!(
            "online lyrics: {} - {} ({:?})",
            online.artist,
            online.title,
            online.quality
        );

        Some(online.doc)
    }
}

fn playlist_id(params: &Value) -> Result<i64> {
    params
        .get("id")
        .and_then(|value| value.as_i64())
        .ok_or_else(|| Error::Other("missing playlist id".into()))
}

fn playlist_name(params: &Value) -> Result<&str> {
    params
        .get("name")
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .ok_or_else(|| Error::Other("missing playlist name".into()))
}

/// Keeps the playable entries of a playlist and maps the stored `index` onto
/// them. Returns the tracks and the queue position to start at.
fn playable_from(items: Vec<(String, Option<Track>)>, index: usize) -> (Vec<Track>, usize) {
    let mut tracks = Vec::new();
    let mut start = None;

    for (position, (_, track)) in items.into_iter().enumerate() {
        let Some(track) = track else { continue };
        if start.is_none() && position >= index {
            start = Some(tracks.len());
        }
        tracks.push(track);
    }

    (tracks, start.unwrap_or(0))
}

fn string_array(params: &Value, key: &str) -> Vec<String> {
    params
        .get(key)
        .and_then(|value| value.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn cache_key(path: &str) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(path: &str, playable: bool) -> (String, Option<Track>) {
        let track = playable.then(|| Track {
            path: path.into(),
            ..Track::default()
        });
        (path.into(), track)
    }

    #[test]
    fn start_index_skips_missing_entries_before_it() {
        let items = vec![
            item("/a", true),
            item("/b", false),
            item("/c", true),
            item("/d", true),
        ];

        let (tracks, start) = playable_from(items, 2);

        let paths: Vec<&str> = tracks.iter().map(|track| track.path.as_str()).collect();
        assert_eq!(paths, ["/a", "/c", "/d"]);
        assert_eq!(start, 1);
    }

    #[test]
    fn start_on_missing_entry_moves_to_next_playable() {
        let items = vec![item("/a", true), item("/b", false), item("/c", true)];

        let (tracks, start) = playable_from(items, 1);

        assert_eq!(tracks[start].path, "/c");
    }

    #[test]
    fn start_past_the_end_falls_back_to_first_playable() {
        let items = vec![item("/a", true), item("/b", true)];

        let (tracks, start) = playable_from(items, 9);

        assert_eq!(tracks.len(), 2);
        assert_eq!(start, 0);
    }
}
