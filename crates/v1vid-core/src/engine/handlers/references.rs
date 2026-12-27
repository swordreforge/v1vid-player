//! Album-reference diagnostics and explicit removal IPC.

use serde_json::Value;

use crate::engine::Engine;
use crate::engine::handlers::{bool_param, str_param};
use crate::error::{Error, Result};
use crate::ipc::Reply;
use crate::model::PlaybackStatus;
use crate::references::manage::{ReferenceSelector, reference_list, remove_reference};

impl Engine {
    pub(crate) fn library_refs_list(&self, _params: Value) -> Result<Reply> {
        Reply::typed(&reference_list(&self.db)?)
    }

    /// Read-only verification of manifests on disk against the DB projection.
    /// Never rewrites a manifest or reference row.
    pub(crate) fn library_refs_verify(&self, _params: Value) -> Result<Reply> {
        let roots = self.config_lock()?.music_roots.clone();
        Reply::typed(&crate::scan::verify_references(&self.db, &roots)?)
    }

    pub(crate) fn library_refs_remove(&self, params: Value) -> Result<Reply> {
        if !bool_param(&params, "confirm").unwrap_or(false) {
            return Err(Error::Ipc(
                "library.refs.remove: confirm=true required".into(),
            ));
        }
        let id = str_param(&params, "id")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let path = str_param(&params, "path")
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let selector = match (id, path) {
            (Some(_), Some(_)) => {
                return Err(Error::Ipc(
                    "library.refs.remove: provide either id or path, not both".into(),
                ));
            }
            (Some(id), None) => ReferenceSelector::Id(id),
            (None, Some(path)) => ReferenceSelector::Path(path),
            (None, None) => {
                return Err(Error::Ipc("library.refs.remove: missing id or path".into()));
            }
        };
        let _operation = self.lock_operations()?;
        self.reject_background_before_reference_change()?;
        if self.player.state().status != PlaybackStatus::Stopped {
            return Err(Error::Other("请先停止播放再移除专辑引用".into()));
        }
        let now = crate::metadata::util::now_secs() as i64;
        Reply::typed(&remove_reference(&self.db, &selector, now)?)
    }
}
