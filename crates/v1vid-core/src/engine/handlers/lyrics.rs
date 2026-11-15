use std::path::Path;

use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::lyrics::{self, LyricDoc};
use crate::model::LyricsLayer;
use crate::paths;

use crate::engine::Engine;

impl Engine {
    pub(crate) fn handle_lyrics(&self, method: &str, params: Value) -> Result<Value> {
        match method {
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
            "lyrics.get" => {
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing path".into()))?;
                let doc = self.lyrics_for(path);
                Ok(serde_json::to_value(doc)?)
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}

impl Engine {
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

fn cache_key(path: &str) -> u64 {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    hasher.finish()
}
