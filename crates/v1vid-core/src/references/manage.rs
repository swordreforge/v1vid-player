//! Explicit album-reference management for R4: list diagnostics and explicit
//! user-initiated removal.
//!
//! Removal is deliberately narrow: it deletes only the selected declaration
//! from its hidden manifest (or the manifest file when the last declaration is
//! removed) and the projected virtual `tracks` / `track_refs` rows. It never
//! touches a keeper audio file, a real collision file, or any other manifest
//! entry. A corrupt or externally changed manifest is a hard conflict rather
//! than something to overwrite.

use std::path::Path;

use crate::api::dto::{ReferenceInfo, ReferenceList, ReferenceRemoveResult};
use crate::db::{Db, TrackReferenceRow};
use crate::error::{Error, Result};
use crate::references::manifest::{
    AlbumReferenceManifest, read_manifest_raw, remove_manifest_file, write_manifest_bytes_atomic,
};
use crate::references::{INVALID_VIRTUAL_COLLISION, ReferenceState};

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ReferenceSelector {
    Id(String),
    Path(String),
}

pub(crate) fn reference_info(row: &TrackReferenceRow) -> ReferenceInfo {
    ReferenceInfo {
        id: row.id.clone(),
        path: row.virtual_path.clone(),
        manifest: row.album_manifest.clone(),
        album_dir: row.album_dir.clone(),
        keeper: row.keeper_path.clone(),
        state: row.state.as_str().to_string(),
        invalid_code: row.invalid_code.clone(),
        invalid_detail: row.invalid_detail.clone(),
        duration_ms: row.identity.duration_ms,
        keeper_size: row.keeper_size,
        keeper_mtime: row.keeper_mtime,
        checked_at: row.checked_at,
        updated_at: row.updated_at,
    }
}

pub(crate) fn reference_list(db: &Db) -> Result<ReferenceList> {
    let mut references: Vec<ReferenceInfo> = db
        .list_track_references()?
        .iter()
        .map(reference_info)
        .collect();
    references.sort_by(|left, right| {
        (left.path.as_str(), left.id.as_str()).cmp(&(right.path.as_str(), right.id.as_str()))
    });
    Ok(ReferenceList {
        revision: db.library_revision(),
        references,
    })
}

fn normalize_reference_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let valid = trimmed.len() == 32 && trimmed.bytes().all(|byte| byte.is_ascii_hexdigit());
    if !valid {
        return Err(Error::Other(format!(
            "无效的专辑引用 id（需要 32 位十六进制）：{raw}"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn find_reference(db: &Db, selector: &ReferenceSelector) -> Result<TrackReferenceRow> {
    match selector {
        ReferenceSelector::Id(raw) => {
            let id = normalize_reference_id(raw)?;
            db.track_reference_by_id(&id)?
                .ok_or_else(|| Error::Other(format!("未找到专辑引用：id={id}")))
        }
        ReferenceSelector::Path(raw) => {
            let path = raw.trim();
            if path.is_empty() {
                return Err(Error::Other("移除专辑引用需要虚拟路径或引用 id".into()));
            }
            db.track_reference_by_virtual_path(path)?
                .ok_or_else(|| Error::Other(format!("未找到专辑引用：{path}")))
        }
    }
}

/// Removes one declaration from its manifest, then removes its virtual DB
/// projection in one transaction. The manifest is the durable source, so an
/// invalid/corrupt or concurrently modified manifest is never overwritten.
pub(crate) fn remove_reference(
    db: &Db,
    selector: &ReferenceSelector,
    now: i64,
) -> Result<ReferenceRemoveResult> {
    let row = find_reference(db, selector)?;
    let manifest_path = Path::new(&row.album_manifest);
    let mut manifest_updated = false;
    let mut manifest_deleted = false;

    match read_manifest_raw(manifest_path) {
        Ok(Some(raw_before)) => {
            let mut manifest =
                AlbumReferenceManifest::from_bytes(&raw_before).map_err(|error| {
                    Error::Other(format!(
                        "专辑引用清单损坏，拒绝修改；请先处理清单文件 {}：{error}",
                        manifest_path.display()
                    ))
                })?;
            manifest.validate().map_err(|error| {
                Error::Other(format!(
                    "专辑引用清单校验失败，拒绝修改；请先处理清单文件 {}：{error}",
                    manifest_path.display()
                ))
            })?;
            if manifest
                .entries
                .iter()
                .any(|entry| entry.id_hex() == row.id)
            {
                manifest.entries.retain(|entry| entry.id_hex() != row.id);
                // Detect a concurrent external edit before the rewrite/delete.
                match read_manifest_raw(manifest_path)? {
                    Some(current) if current == raw_before => {}
                    _ => {
                        return Err(Error::Other(format!(
                            "专辑引用清单在移除前被外部修改，请重新扫描后再试：{}",
                            manifest_path.display()
                        )));
                    }
                }
                if manifest.entries.is_empty() {
                    remove_manifest_file(manifest_path)?;
                    manifest_deleted = true;
                } else {
                    manifest.updated_at = now;
                    manifest.validate()?;
                    let bytes = manifest.to_bytes()?;
                    write_manifest_bytes_atomic(manifest_path, &bytes)?;
                    manifest_updated = true;
                }
            }
        }
        Ok(None) => {
            // A missing manifest leaves only a stale projected row; explicit
            // removal may still clean it up without creating a manifest.
        }
        Err(error) => {
            return Err(Error::Other(format!(
                "无法读取专辑引用清单，拒绝修改 {}：{error}",
                manifest_path.display()
            )));
        }
    }

    // A real file occupying the virtual path wins as a physical track; only
    // the collision reference row is removed, never the physical track row.
    let keep_physical_track = row.state == ReferenceState::Invalid
        && row.invalid_code.as_deref() == Some(INVALID_VIRTUAL_COLLISION);
    let revision =
        db.remove_reference_projection(&row.id, &row.virtual_path, keep_physical_track)?;

    Ok(ReferenceRemoveResult {
        id: row.id,
        path: row.virtual_path,
        keeper: row.keeper_path,
        manifest: row.album_manifest,
        manifest_updated,
        manifest_deleted,
        revision,
    })
}
