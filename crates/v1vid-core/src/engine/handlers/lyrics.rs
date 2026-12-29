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

                {
                    let mut config = self.config_lock()?;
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
            "lyrics.meting" => {
                match params.get("url").and_then(|value| value.as_str()) {
                    Some(url) => {
                        let url = url.trim().to_string();
                        {
                            let mut config = self.config_lock()?;
                            config.meting_url = url.clone();
                            config.save()?;
                        }
                        Ok(json!({ "ok": true, "url": url }))
                    }
                    // Read back, so the settings page can show what is stored
                    // instead of only what it last typed.
                    None => {
                        let url = self.config_lock()?.meting_url.clone();
                        Ok(json!({ "url": url }))
                    }
                }
            }
            "lyrics.get" => {
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing path".into()))?;
                let doc = self.lyrics_lookup.get(path);
                Ok(serde_json::to_value(doc.as_deref())?)
            }
            "lyrics.lookup" => {
                let path = params
                    .get("path")
                    .and_then(|value| value.as_str())
                    .ok_or_else(|| Error::Other("missing path".into()))?;
                Ok(serde_json::to_value(self.lyrics_lookup.lookup(path))?)
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
