use serde_json::{Value, json};

use crate::error::{Error, Result};
use crate::model::LyricsLayer;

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
                let doc = self.lyrics_lookup.get(path);
                Ok(serde_json::to_value(doc)?)
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
