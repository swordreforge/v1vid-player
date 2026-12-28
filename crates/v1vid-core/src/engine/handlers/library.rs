use std::path::PathBuf;

use serde_json::{Value, json};

use crate::api::dto::{LibrarySync, VocalClass};
use crate::db::LibrarySyncData;
use crate::engine::handlers::{bool_param, str_param};
use crate::engine::{Engine, LibrarySnapshotCache, wants_rkyv};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::ipc::protocol::{BINARY_FORMAT_SYNC_RKYV, BINARY_SCHEMA_SYNC};
use crate::scan::ScanOptions;

/// One `library.*` IPC method.
type LibraryRoute = fn(&Engine, Value) -> Result<Reply>;

/// The `library.*` surface, in the same table shape as the player routes.
const LIBRARY_ROUTES: &[(&str, LibraryRoute)] = &[
    ("library.list", Engine::library_list),
    ("library.snapshot", Engine::library_snapshot),
    ("library.search", Engine::library_search),
    ("library.scan", Engine::library_scan),
    ("library.scan.status", Engine::library_scan_status),
    ("library.analyze", Engine::library_analyze),
    ("library.analyze.status", Engine::library_analyze_status),
    ("library.vocal.snapshot", Engine::library_vocal_snapshot),
    ("library.vocal.analyze", Engine::library_vocal_analyze),
    ("library.vocal.status", Engine::library_vocal_status),
    ("library.vocal.cancel", Engine::library_vocal_cancel),
    ("library.vocal.set", Engine::library_vocal_set),
    (
        "library.metadata.inventory",
        Engine::library_metadata_inventory,
    ),
    ("library.metadata.plan", Engine::library_metadata_plan),
    (
        "library.metadata.plan_result",
        Engine::library_metadata_plan_result,
    ),
    ("library.metadata.archive", Engine::library_metadata_archive),
    ("library.metadata.apply", Engine::library_metadata_apply),
    ("library.metadata.status", Engine::library_metadata_status),
    (
        "library.metadata.rollback",
        Engine::library_metadata_rollback,
    ),
    ("library.organize.plan", Engine::library_organize_plan),
    (
        "library.organize.plan_start",
        Engine::library_organize_plan_start,
    ),
    (
        "library.organize.plan_result",
        Engine::library_organize_plan_result,
    ),
    ("library.organize.archive", Engine::library_organize_archive),
    ("library.organize.apply", Engine::library_organize_apply),
    ("library.organize.move", Engine::library_organize_move_path),
    ("library.organize.status", Engine::library_organize_status),
    (
        "library.organize.rollback",
        Engine::library_organize_rollback,
    ),
    (
        "library.audio_test.analyze",
        Engine::library_audio_test_analyze,
    ),
    (
        "library.audio_test.status",
        Engine::library_audio_test_status,
    ),
    (
        "library.audio_test.result",
        Engine::library_audio_test_result,
    ),
    (
        "library.audio_test.detail",
        Engine::library_audio_test_detail,
    ),
    (
        "library.audio_test.cancel",
        Engine::library_audio_test_cancel,
    ),
    ("library.slim.analyze", Engine::library_slim_analyze),
    ("library.slim.status", Engine::library_slim_status),
    ("library.slim.result", Engine::library_slim_result),
    ("library.slim.cancel", Engine::library_slim_cancel),
    ("library.slim.plan", Engine::library_slim_plan),
    ("library.slim.apply", Engine::library_slim_apply),
    ("library.slim.rollback", Engine::library_slim_rollback),
    (
        "library.slim.quarantine.list",
        Engine::library_slim_quarantine_list,
    ),
    (
        "library.slim.quarantine.plan",
        Engine::library_slim_quarantine_plan,
    ),
    (
        "library.slim.quarantine.purge",
        Engine::library_slim_quarantine_purge,
    ),
    ("library.refs.list", Engine::library_refs_list),
    ("library.refs.verify", Engine::library_refs_verify),
    ("library.refs.remove", Engine::library_refs_remove),
    ("library.roots", Engine::library_roots),
    ("library.roots.add", Engine::library_roots_add),
    ("library.roots.remove", Engine::library_roots_remove),
    ("library.covers", Engine::library_covers),
];

impl Engine {
    pub(crate) fn handle_library(&self, method: &str, params: Value) -> Result<Reply> {
        let route = LIBRARY_ROUTES
            .iter()
            .find_map(|(name, route)| (*name == method).then_some(*route))
            .ok_or_else(|| Error::Ipc(format!("unknown method: {method}")))?;

        route(self, params)
    }

    fn library_list(&self, _params: Value) -> Result<Reply> {
        let tracks = self.db.list_tracks()?;
        Reply::typed(&tracks)
    }

    fn library_snapshot(&self, params: Value) -> Result<Reply> {
        if let Some(since) = since_revision_param(&params) {
            if since == 0 {
                return Ok(self.snapshot_cache()?.reply_sync_full(&params));
            }
            let data = self.db.library_sync(since)?;
            return sync_reply(&params, data);
        }
        Ok(self.snapshot_cache()?.reply(&params))
    }

    /// Reuses the encoded JSON/rkyv snapshot while `Db::library_revision`
    /// stays unchanged. Building happens without holding the cache lock so a
    /// slow database read cannot block other snapshot readers.
    ///
    /// The cache revision always comes from the same connection lock as the
    /// snapshot rows, never from a separate counter that could advance in
    /// between.
    fn snapshot_cache(&self) -> Result<LibrarySnapshotCache> {
        let revision = self.db.library_revision();
        {
            let guard = self
                .snapshot_cache
                .lock()
                .map_err(|_| Error::Other("snapshot cache lock poisoned".into()))?;
            if let Some(cache) = guard.as_ref().filter(|cache| cache.matches(revision)) {
                return Ok(cache.clone());
            }
        }

        let (revision, snapshot) = self.db.library_snapshot_with_revision()?;
        let cache = LibrarySnapshotCache::build(revision, &snapshot)?;
        let mut guard = self
            .snapshot_cache
            .lock()
            .map_err(|_| Error::Other("snapshot cache lock poisoned".into()))?;
        if guard
            .as_ref()
            .is_none_or(|cached| cached.revision() < cache.revision())
        {
            *guard = Some(cache.clone());
        }
        Ok(cache)
    }

    fn library_search(&self, params: Value) -> Result<Reply> {
        let query = crate::engine::handlers::str_param(&params, "query").unwrap_or_default();
        let tracks = self.db.search(query)?;
        Reply::typed(&tracks)
    }

    fn library_scan(&self, _params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        let roots = self.music_roots()?;
        let options = self.scan_options()?;
        let status = self.scan_job.start(self.db.clone(), roots, options);
        Reply::typed(&status)
    }

    fn library_scan_status(&self, _params: Value) -> Result<Reply> {
        let status = self.scan_job.status();
        Reply::typed(&status)
    }

    fn library_analyze(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        let force = bool_param(&params, "force").unwrap_or(false);
        let started = self.analysis.start(self.db.clone(), force);
        Ok(Reply::from(json!({
            "started": started,
            "status": self.analysis.status(),
        })))
    }

    fn library_analyze_status(&self, _params: Value) -> Result<Reply> {
        Ok(Reply::from(json!(self.analysis.status())))
    }

    fn library_vocal_snapshot(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.db.vocal_snapshot()?)
    }

    fn library_vocal_analyze(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        let force = bool_param(&params, "force").unwrap_or(false);
        let started = self.vocal.start(self.db.clone(), force);
        Ok(Reply::from(json!({
            "started": started,
            "status": self.vocal.status(),
        })))
    }

    fn library_vocal_status(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.vocal.status())
    }

    fn library_vocal_cancel(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&self.vocal.request_cancel())
    }

    fn library_vocal_set(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        let path = str_param(&params, "path")
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| Error::Ipc("library.vocal.set: missing path".into()))?;
        let class_value = str_param(&params, "class")
            .ok_or_else(|| Error::Ipc("library.vocal.set: missing class".into()))?;
        let class = VocalClass::parse(class_value).ok_or_else(|| {
            Error::Ipc(format!(
                "library.vocal.set: unknown class {class_value:?} (expected vocal, instrumental or unknown)"
            ))
        })?;
        self.db.set_vocal_manual(path, class)?;
        Ok(Reply::from(json!({
            "ok": true,
            "path": path,
            "class": class.as_str(),
        })))
    }

    fn library_roots(&self, _params: Value) -> Result<Reply> {
        let roots = self.music_roots()?;
        Reply::typed(&roots)
    }

    fn library_roots_add(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;
        let path = root_argument(&params)?;
        if !path.is_dir() {
            return Err(Error::Other(format!(
                "{} is not a directory",
                path.display()
            )));
        }

        let roots = {
            let mut config = self.config_lock()?;
            if !config.music_roots.iter().any(|root| root == &path) {
                config.music_roots.push(path);
                config.save()?;
            }
            config.music_roots.clone()
        };

        // Adding a root is pointless without indexing it, so the scan starts
        // here instead of waiting for the next manual scan.
        let options = self.scan_options()?;
        self.scan_job.start(self.db.clone(), roots.clone(), options);
        Reply::typed(&roots)
    }

    /// Reads or changes the strict cover policy. Setting it starts a scan:
    /// `cover_path` is written at index time, so existing rows keep a sidecar
    /// cover until they are read again.
    fn library_covers(&self, params: Value) -> Result<Reply> {
        let _operation = self.lock_operations()?;
        let Some(strict) = bool_param(&params, "strict") else {
            return Ok(Reply::from(
                json!({ "strict": self.scan_options()?.strict_covers }),
            ));
        };
        self.reject_while_organize_running()?;

        let (roots, changed) = {
            let mut config = self.config_lock()?;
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

        Ok(Reply::from(json!({ "strict": strict })))
    }

    fn library_roots_remove(&self, params: Value) -> Result<Reply> {
        let path = root_argument(&params)?;
        let _operation = self.lock_operations()?;
        self.reject_while_organize_running()?;

        let roots = {
            let mut config = self.config_lock()?;
            let before = config.music_roots.len();
            config.music_roots.retain(|root| root != &path);
            if config.music_roots.len() != before {
                config.save()?;
            }
            config.music_roots.clone()
        };

        // Removing a root only stops future scans; already indexed rows stay,
        // and pruning them is not part of a scan.
        Reply::typed(&roots)
    }

    /// The configured scan roots.
    fn music_roots(&self) -> Result<Vec<PathBuf>> {
        Ok(self.config_lock()?.music_roots.clone())
    }

    /// The scan options in force. A poisoned config lock is reported instead
    /// of silently falling back to a different scan policy.
    pub(crate) fn scan_options(&self) -> Result<ScanOptions> {
        Ok(ScanOptions {
            strict_covers: self.config_lock()?.strict_covers,
        })
    }
}

/// `since_revision` asks for an incremental answer; an invalid/missing value
/// is treated as 0 (full snapshot) rather than failing the UI refresh.
fn since_revision_param(params: &Value) -> Option<u64> {
    params
        .get("since_revision")
        .map(|value| value.as_u64().unwrap_or(0))
}

fn sync_reply(params: &Value, data: LibrarySyncData) -> Result<Reply> {
    let snapshot = if data.full || !data.snapshot.is_empty() {
        Some(data.snapshot)
    } else {
        None
    };
    let sync = LibrarySync {
        revision: data.revision,
        full: data.full,
        snapshot,
        removed: data.removed,
    };
    if wants_rkyv(params) {
        Ok(Reply::binary(
            BINARY_FORMAT_SYNC_RKYV,
            BINARY_SCHEMA_SYNC,
            sync.to_rkyv()?,
        ))
    } else {
        Reply::typed(&sync)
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
    use serde_json::json;

    use super::{LIBRARY_ROUTES, since_revision_param, sync_reply};
    use crate::api::dto::{LibrarySnapshot, LibrarySync};
    use crate::db::LibrarySyncData;
    use crate::engine::LibrarySnapshotCache;
    use crate::ipc::Reply;
    use crate::ipc::protocol::{
        BINARY_FORMAT_SNAPSHOT_RKYV, BINARY_FORMAT_SYNC_RKYV, BINARY_SCHEMA_SNAPSHOT,
        BINARY_SCHEMA_SYNC,
    };

    #[test]
    fn snapshot_format_negotiates_binary_and_defaults_to_json() {
        let snapshot = LibrarySnapshot::default();
        let cache = LibrarySnapshotCache::build(7, &snapshot).unwrap();
        assert!(cache.matches(7));
        assert!(!cache.matches(8));
        match cache.reply(&json!({ "format": "rkyv" })) {
            Reply::Binary {
                format,
                schema,
                payload,
            } => {
                assert_eq!(format, BINARY_FORMAT_SNAPSHOT_RKYV);
                assert_eq!(schema, BINARY_SCHEMA_SNAPSHOT);
                let decoded = LibrarySnapshot::from_rkyv(&payload).unwrap();
                assert!(decoded.tracks.is_empty());
                assert!(decoded.strings.is_empty());
            }
            _ => panic!("expected binary reply"),
        }
        assert!(matches!(cache.reply(&json!({})), Reply::Raw(_)));

        match cache.reply_sync_full(&json!({ "format": "rkyv" })) {
            Reply::Binary {
                format,
                schema,
                payload,
            } => {
                assert_eq!(format, BINARY_FORMAT_SYNC_RKYV);
                assert_eq!(schema, BINARY_SCHEMA_SYNC);
                let decoded = LibrarySync::from_rkyv(&payload).unwrap();
                assert_eq!(decoded.revision, 7);
                assert!(decoded.full);
                assert!(decoded.snapshot.unwrap().is_empty());
                assert!(decoded.removed.is_empty());
            }
            _ => panic!("expected binary sync reply"),
        }
        match cache.reply_sync_full(&json!({})) {
            Reply::Raw(raw) => {
                let decoded: LibrarySync = serde_json::from_str(raw.get()).unwrap();
                assert_eq!(decoded.revision, 7);
                assert!(decoded.full);
                assert!(decoded.removed.is_empty());
            }
            _ => panic!("expected raw JSON sync reply"),
        }
    }

    #[test]
    fn since_revision_param_treats_missing_and_invalid_as_full() {
        assert_eq!(since_revision_param(&json!({})), None);
        assert_eq!(
            since_revision_param(&json!({ "since_revision": 9 })),
            Some(9)
        );
        assert_eq!(
            since_revision_param(&json!({ "since_revision": null })),
            Some(0)
        );
        assert_eq!(
            since_revision_param(&json!({ "since_revision": -3 })),
            Some(0)
        );
        assert_eq!(
            since_revision_param(&json!({ "since_revision": "bad" })),
            Some(0)
        );
    }

    #[test]
    fn sync_reply_encodes_tombstone_only_delta_and_empty_snapshot() {
        let data = LibrarySyncData {
            revision: 9,
            full: false,
            snapshot: LibrarySnapshot::default(),
            removed: vec!["/music/gone.flac".into()],
        };
        match sync_reply(&json!({ "format": "rkyv" }), data).unwrap() {
            Reply::Binary {
                format,
                schema,
                payload,
            } => {
                assert_eq!(format, BINARY_FORMAT_SYNC_RKYV);
                assert_eq!(schema, BINARY_SCHEMA_SYNC);
                let decoded = LibrarySync::from_rkyv(&payload).unwrap();
                assert_eq!(decoded.revision, 9);
                assert!(!decoded.full);
                assert!(decoded.snapshot.is_none());
                assert_eq!(decoded.removed, ["/music/gone.flac"]);
            }
            _ => panic!("expected binary sync reply"),
        }

        let data = LibrarySyncData {
            revision: 10,
            full: true,
            snapshot: LibrarySnapshot::default(),
            removed: Vec::new(),
        };
        match sync_reply(&json!({}), data).unwrap() {
            Reply::Raw(raw) => {
                let decoded: LibrarySync = serde_json::from_str(raw.get()).unwrap();
                assert_eq!(decoded.revision, 10);
                assert!(decoded.full);
                assert!(decoded.snapshot.is_some());
                assert!(decoded.removed.is_empty());
            }
            _ => panic!("expected raw JSON sync reply"),
        }
    }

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
