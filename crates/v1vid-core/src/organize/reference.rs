//! Organizer album-reference cascade planning.
//!
//! Uses the organizer's exact planned file/directory moves to rewrite keeper
//! relative paths in reference manifests, move/repoint virtual paths, and
//! update `track_refs` in the same DB transaction. Manifest before/after bytes
//! are journaled so rollback restores exact files and declarations.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::*;
use crate::db::ReferenceRelocate;
use crate::references::manifest::{read_manifest_raw, write_manifest_bytes_atomic};
use crate::references::{
    ALBUM_REFS_FILE_NAME, AlbumReferenceManifest, ReferenceState, relative_path,
};

const INVALID_VIRTUAL_COLLISION: &str = "virtual_collision";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct OrganizeManifestCheckpoint {
    pub old_path: String,
    pub new_path: String,
    #[serde(default)]
    pub before: Option<Vec<u8>>,
    #[serde(default)]
    pub after: Option<Vec<u8>>,
    /// `planned`, `written`, `restored` or `conflict`.
    #[serde(default)]
    pub state: String,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ReferenceCascade {
    pub manifests: Vec<OrganizeManifestCheckpoint>,
    pub relocates: Vec<ReferenceRelocate>,
    pub track_moves: Vec<TrackPathMove>,
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = result
                    .file_name()
                    .is_some_and(|name| name != std::ffi::OsStr::new(".."));
                if can_pop {
                    result.pop();
                } else if !path.is_absolute() {
                    result.push("..");
                }
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

struct PathMover {
    exact: HashMap<PathBuf, PathBuf>,
    dirs: Vec<(PathBuf, PathBuf)>,
}

impl PathMover {
    fn new(moves: &[PlannedMove], album_moves: &[PlannedAlbumMove]) -> Self {
        let mut exact = HashMap::new();
        for planned in moves {
            for file in &planned.files {
                if file.copy {
                    continue;
                }
                exact.insert(
                    normalize_lexical(&file.source),
                    normalize_lexical(&file.target),
                );
            }
        }
        let mut dirs: Vec<(PathBuf, PathBuf)> = album_moves
            .iter()
            .map(|planned| {
                (
                    normalize_lexical(&planned.source_dir),
                    normalize_lexical(&planned.target_dir),
                )
            })
            .collect();
        dirs.sort_by_key(|(source, _)| std::cmp::Reverse(source.components().count()));
        Self { exact, dirs }
    }

    fn map_path(&self, path: &Path) -> PathBuf {
        let normalized = normalize_lexical(path);
        if let Some(target) = self.exact.get(&normalized) {
            return target.clone();
        }
        for (source, target) in &self.dirs {
            if normalized == *source {
                return target.clone();
            }
            if let Ok(relative) = normalized.strip_prefix(source) {
                return normalize_lexical(&target.join(relative));
            }
        }
        normalized
    }
}

pub(super) fn plan_reference_cascade(
    db: &Db,
    moves: &[PlannedMove],
    album_moves: &[PlannedAlbumMove],
) -> Result<ReferenceCascade> {
    let references = db.list_track_references()?;
    if references.is_empty() && album_moves.is_empty() {
        return Ok(ReferenceCascade::default());
    }
    let mover = PathMover::new(moves, album_moves);
    let references_by_id: HashMap<&str, &crate::db::TrackReferenceRow> = references
        .iter()
        .map(|reference| (reference.id.as_str(), reference))
        .collect();
    let mut manifest_paths: BTreeSet<PathBuf> = BTreeSet::new();
    for reference in &references {
        let path = PathBuf::from(&reference.album_manifest);
        if path.is_file() {
            manifest_paths.insert(path);
        }
    }
    for planned in album_moves {
        let manifest = planned.source_dir.join(ALBUM_REFS_FILE_NAME);
        if manifest.is_file() {
            manifest_paths.insert(manifest);
        }
    }

    let now = now_secs() as i64;
    let mut cascade = ReferenceCascade::default();
    let mut planned_track_old: HashSet<String> = HashSet::new();
    for planned in moves {
        for path_move in &planned.tracks {
            planned_track_old.insert(path_move.old_path.clone());
        }
    }
    for planned in album_moves {
        for path_move in &planned.tracks {
            planned_track_old.insert(path_move.old_path.clone());
        }
    }

    for manifest_path in manifest_paths {
        let Some(raw_before) = read_manifest_raw(&manifest_path)? else {
            continue;
        };
        let manifest = match AlbumReferenceManifest::from_bytes(&raw_before) {
            Ok(manifest) if manifest.validate().is_ok() => manifest,
            Ok(_) => {
                tracing::warn!(
                    "organize reference cascade: invalid manifest {}; leaving untouched",
                    manifest_path.display()
                );
                continue;
            }
            Err(error) => {
                tracing::warn!(
                    "organize reference cascade: unreadable manifest {}: {error}; leaving untouched",
                    manifest_path.display()
                );
                continue;
            }
        };
        let old_manifest = normalize_lexical(&manifest_path);
        let Some(old_dir) = old_manifest.parent().map(Path::to_path_buf) else {
            continue;
        };
        let new_manifest = mover.map_path(&old_manifest);
        let Some(new_dir) = new_manifest.parent().map(Path::to_path_buf) else {
            continue;
        };

        let mut next = manifest.clone();
        let mut entry_targets: HashMap<[u8; 16], (String, String, String)> = HashMap::new();
        for entry in &mut next.entries {
            let old_keeper = normalize_lexical(&old_dir.join(&entry.keeper));
            let new_keeper = mover.map_path(&old_keeper);
            let new_virtual = normalize_lexical(&new_dir.join(&entry.path));
            let new_keeper_text = new_keeper.to_string_lossy().into_owned();
            let new_virtual_text = new_virtual.to_string_lossy().into_owned();
            let relative = if new_keeper != old_keeper || new_dir != old_dir {
                relative_path(&new_dir, &new_keeper)?.to_string()
            } else {
                entry.keeper.clone()
            };
            if relative != entry.keeper {
                entry.keeper = relative;
            }
            entry_targets.insert(
                entry.id,
                (
                    new_keeper_text,
                    new_virtual_text,
                    new_manifest.to_string_lossy().into_owned(),
                ),
            );
        }
        let content_bytes = next.to_bytes()?;
        if content_bytes != raw_before {
            next.updated_at = now;
            next.validate()?;
            let after = next.to_bytes()?;
            cascade.manifests.push(OrganizeManifestCheckpoint {
                old_path: old_manifest.to_string_lossy().into_owned(),
                new_path: new_manifest.to_string_lossy().into_owned(),
                before: Some(raw_before),
                after: Some(after),
                state: "planned".into(),
            });
        }

        for entry in &manifest.entries {
            let Some((new_keeper, new_virtual, new_manifest_text)) = entry_targets.get(&entry.id)
            else {
                continue;
            };
            let id = entry.id_hex();
            let Some(row) = references_by_id.get(id.as_str()) else {
                continue;
            };
            let new_dir_text = new_dir.to_string_lossy().into_owned();
            let changed = row.virtual_path != *new_virtual
                || row.album_manifest != *new_manifest_text
                || row.album_dir != new_dir_text
                || row.keeper_path != *new_keeper;
            if !changed {
                continue;
            }
            let is_collision = row.state == ReferenceState::Invalid
                && row.invalid_code.as_deref() == Some(INVALID_VIRTUAL_COLLISION);
            if row.virtual_path != *new_virtual
                && !is_collision
                && !planned_track_old.contains(&row.virtual_path)
                && db.has_track_path(&row.virtual_path)?
            {
                planned_track_old.insert(row.virtual_path.clone());
                cascade.track_moves.push(TrackPathMove {
                    old_path: row.virtual_path.clone(),
                    new_path: new_virtual.clone(),
                    old_media: None,
                    new_media: None,
                    old_album: None,
                    new_album: None,
                    old_cover: None,
                    new_cover: None,
                    reset_album_aggregates: false,
                });
            }
            cascade.relocates.push(ReferenceRelocate {
                id: row.id.clone(),
                old_virtual_path: row.virtual_path.clone(),
                new_virtual_path: new_virtual.clone(),
                old_manifest: row.album_manifest.clone(),
                new_manifest: new_manifest_text.clone(),
                old_album_dir: row.album_dir.clone(),
                new_album_dir: new_dir_text,
                old_keeper: row.keeper_path.clone(),
                new_keeper: new_keeper.clone(),
            });
        }
    }
    cascade.track_moves.sort_by(|left, right| {
        (left.old_path.as_str(), left.new_path.as_str())
            .cmp(&(right.old_path.as_str(), right.new_path.as_str()))
    });
    cascade
        .relocates
        .sort_by(|left, right| left.id.cmp(&right.id));
    cascade
        .manifests
        .sort_by(|left, right| left.old_path.cmp(&right.old_path));
    Ok(cascade)
}

pub(super) fn apply_manifests(journal: &mut OrganizeJournal, journal_dir: &Path) -> Result<()> {
    let mut changed = false;
    for index in 0..journal.manifests.len() {
        if journal.manifests[index].state != "planned" {
            continue;
        }
        let checkpoint = journal.manifests[index].clone();
        let path = Path::new(&checkpoint.new_path);
        let current = read_manifest_raw(path)?;
        if current != checkpoint.before {
            return Err(Error::Other(format!(
                "专辑引用清单在整理移动后发生变化，拒绝覆盖：{}",
                path.display()
            )));
        }
        let Some(after) = checkpoint.after.as_ref() else {
            return Err(Error::Other(format!(
                "专辑引用清单缺少待写入内容：{}",
                path.display()
            )));
        };
        write_manifest_bytes_atomic(path, after)?;
        journal.manifests[index].state = "written".into();
        changed = true;
    }
    if changed {
        journal.updated_at = now_secs();
        write_journal(journal_dir, journal)?;
    }
    Ok(())
}

/// Restores manifest bytes after files/directories have been moved back to
/// their original locations. External modifications are preserved as errors.
pub(super) fn restore_manifests(journal: &mut OrganizeJournal) -> Result<()> {
    for checkpoint in &mut journal.manifests {
        let old_path = Path::new(&checkpoint.old_path);
        let new_path = Path::new(&checkpoint.new_path);
        let current_path = if old_path == new_path || old_path.exists() {
            old_path
        } else if new_path.exists() {
            // Directory move rollback could not restore the original path;
            // do not overwrite an externally placed copy.
            return Err(Error::Other(format!(
                "专辑引用清单回滚冲突：原清单路径缺失，保留现场：{}",
                checkpoint.old_path
            )));
        } else {
            old_path
        };
        let current = read_manifest_raw(current_path)?;
        if current == checkpoint.before {
            checkpoint.state = "restored".into();
            continue;
        }
        if current != checkpoint.after {
            checkpoint.state = "conflict".into();
            return Err(Error::Other(format!(
                "专辑引用清单回滚冲突：内容已被外部修改或损坏，保留现场：{}",
                current_path.display()
            )));
        }
        match &checkpoint.before {
            Some(bytes) => write_manifest_bytes_atomic(current_path, bytes)?,
            None => crate::references::manifest::remove_manifest_file(current_path)?,
        }
        checkpoint.state = "restored".into();
    }
    Ok(())
}
