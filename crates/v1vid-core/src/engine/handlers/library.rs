use std::path::PathBuf;

use serde_json::{Value, json};

use crate::engine::handlers::bool_param;
use crate::error::{Error, Result};
use crate::scan::ScanOptions;

use crate::engine::Engine;

/// One `library.*` IPC method.
type LibraryRoute = fn(&Engine, Value) -> Result<Value>;

/// The `library.*` surface, in the same table shape as the player routes.
const LIBRARY_ROUTES: &[(&str, LibraryRoute)] = &[
    ("library.list", Engine::library_list),
    ("library.search", Engine::library_search),
    ("library.scan", Engine::library_scan),
    ("library.scan.status", Engine::library_scan_status),
    ("library.analyze", Engine::library_analyze),
    ("library.analyze.status", Engine::library_analyze_status),
    ("library.roots", Engine::library_roots),
    ("library.roots.add", Engine::library_roots_add),
    ("library.roots.remove", Engine::library_roots_remove),
    ("library.covers", Engine::library_covers),
];

impl Engine {
    pub(crate) fn handle_library(&self, method: &str, params: Value) -> Result<Value> {
        let route = LIBRARY_ROUTES
            .iter()
            .find_map(|(name, route)| (*name == method).then_some(*route))
            .ok_or_else(|| Error::Ipc(format!("unknown method: {method}")))?;

        route(self, params)
    }

    fn library_list(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(self.db.list_tracks()?)?)
    }

    fn library_search(&self, params: Value) -> Result<Value> {
        let query = crate::engine::handlers::str_param(&params, "query").unwrap_or_default();
        Ok(serde_json::to_value(self.db.search(query)?)?)
    }

    fn library_scan(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(self.scan_job.start(
            self.db.clone(),
            self.music_roots(),
            self.scan_options(),
        ))?)
    }

    fn library_scan_status(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(self.scan_job.status())?)
    }

    fn library_analyze(&self, params: Value) -> Result<Value> {
        let force = bool_param(&params, "force").unwrap_or(false);
        let started = self.analysis.start(self.db.clone(), force);
        Ok(json!({
            "started": started,
            "status": self.analysis.status(),
        }))
    }

    fn library_analyze_status(&self, _params: Value) -> Result<Value> {
        Ok(json!(self.analysis.status()))
    }

    fn library_roots(&self, _params: Value) -> Result<Value> {
        Ok(serde_json::to_value(self.music_roots())?)
    }

    fn library_roots_add(&self, params: Value) -> Result<Value> {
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

        // Adding a root is pointless without indexing it, so the scan starts
        // here instead of waiting for the next manual scan.
        self.scan_job
            .start(self.db.clone(), roots.clone(), self.scan_options());
        Ok(serde_json::to_value(roots)?)
    }

    /// Reads or changes the strict cover policy. Setting it starts a scan:
    /// `cover_path` is written at index time, so existing rows keep a sidecar
    /// cover until they are read again.
    fn library_covers(&self, params: Value) -> Result<Value> {
        let Some(strict) = bool_param(&params, "strict") else {
            return Ok(json!({ "strict": self.scan_options().strict_covers }));
        };

        let (roots, changed) = {
            let mut config = self
                .config
                .lock()
                .map_err(|_| Error::Other("config lock poisoned".into()))?;
            let changed = config.strict_covers != strict;
            if changed {
                config.strict_covers = strict;
                config.save()?;
            }
            (config.music_roots.clone(), changed)
        };

        if changed && !roots.is_empty() {
            self.scan_job.start(
                self.db.clone(),
                roots,
                ScanOptions {
                    strict_covers: strict,
                },
            );
        }

        Ok(json!({ "strict": strict }))
    }

    fn library_roots_remove(&self, params: Value) -> Result<Value> {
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

        // Removing a root only stops future scans; already indexed rows stay,
        // and pruning them is not part of a scan.
        Ok(serde_json::to_value(roots)?)
    }

    /// The configured scan roots, empty when the lock is poisoned. Both
    /// `library.scan` and `library.roots` treat that as "nothing to scan"
    /// rather than failing the call.
    fn music_roots(&self) -> Vec<PathBuf> {
        self.config
            .lock()
            .map(|config| config.music_roots.clone())
            .unwrap_or_default()
    }

    /// The scan options in force. A poisoned lock keeps the honest default
    /// (strict covers) instead of silently guessing.
    pub(crate) fn scan_options(&self) -> ScanOptions {
        ScanOptions {
            strict_covers: self
                .config
                .lock()
                .map(|config| config.strict_covers)
                .unwrap_or(true),
        }
    }
}

/// `library.roots.*` takes one path. An unquoted `~` is expanded here because
/// the daemon's cwd is not the shell that typed it.
fn root_argument(params: &Value) -> Result<PathBuf> {
    let raw = crate::engine::handlers::str_param(params, "path")
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .ok_or_else(|| Error::Other("missing path".into()))?;

    let expanded = raw
        .strip_prefix("~/")
        .or_else(|| raw.strip_prefix("~\\"))
        .and_then(|rest| dirs::home_dir().map(|home| home.join(rest)));
    Ok(expanded.unwrap_or_else(|| PathBuf::from(raw)))
}

#[cfg(test)]
mod tests {
    use crate::engine::handlers::library::LIBRARY_ROUTES;

    #[test]
    fn library_routes_are_unique_and_namespaced() {
        let mut names: Vec<&str> = LIBRARY_ROUTES.iter().map(|(name, _)| *name).collect();
        names.sort_unstable();
        assert!(
            names.windows(2).all(|pair| pair[0] != pair[1]),
            "duplicate library route in {names:?}"
        );
        assert!(
            names.iter().all(|name| name.starts_with("library.")),
            "library route outside the library namespace: {names:?}"
        );
    }
}
