use std::path::PathBuf;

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
            "library.roots.add" => {
                let path = root_argument(&params)?;
                if !path.is_dir() {
                    return Err(Error::Other(format!(
                        "{} is not a directory",
                        path.display()
                    )));
                }

                let roots = {
                    let mut config = self
                        .config
                        .lock()
                        .map_err(|_| Error::Other("config lock poisoned".into()))?;
                    if !config.music_roots.iter().any(|root| root == &path) {
                        config.music_roots.push(path);
                        config.save()?;
                    }
                    config.music_roots.clone()
                };

                // Adding a root is pointless without indexing it, so the scan
                // starts here instead of waiting for the next manual scan.
                self.scan_job.start(self.db.clone(), roots.clone());
                Ok(serde_json::to_value(roots)?)
            }
            "library.roots.remove" => {
                let path = root_argument(&params)?;

                let roots = {
                    let mut config = self
                        .config
                        .lock()
                        .map_err(|_| Error::Other("config lock poisoned".into()))?;
                    let before = config.music_roots.len();
                    config.music_roots.retain(|root| root != &path);
                    if config.music_roots.len() != before {
                        config.save()?;
                    }
                    config.music_roots.clone()
                };

                // Removing a root only stops future scans; already indexed
                // rows stay, and pruning them is not part of a scan.
                Ok(serde_json::to_value(roots)?)
            }
            _ => Err(Error::Ipc(format!("unknown method: {method}"))),
        }
    }
}

/// `library.roots.*` takes one path. An unquoted `~` is expanded here because
/// the daemon's cwd is not the shell that typed it.
fn root_argument(params: &Value) -> Result<PathBuf> {
    let raw = params
        .get("path")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| Error::Other("missing path".into()))?;

    let expanded = raw
        .strip_prefix("~/")
        .or_else(|| raw.strip_prefix("~\\"))
        .and_then(|rest| dirs::home_dir().map(|home| home.join(rest)));
    Ok(expanded.unwrap_or_else(|| PathBuf::from(raw)))
}
