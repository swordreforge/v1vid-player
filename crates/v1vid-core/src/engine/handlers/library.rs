use serde_json::{Value, json};

use crate::error::{Error, Result};

use crate::engine::Engine;

impl Engine {
    pub(crate) fn handle_library(&self, method: &str, params: Value) -> Result<Value> {
        match method {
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
                Ok(serde_json::to_value(
                    self.scan_job.start(self.db.clone(), roots),
                )?)
            }
            "library.scan.status" => Ok(serde_json::to_value(self.scan_job.status())?),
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
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}
