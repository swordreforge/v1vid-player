//! Album-reference manifest discovery/projection during library scans.
//!
//! The binary manifest is the durable declaration; this pass resolves every
//! declared entry against the filesystem and current roots, performs at most
//! one atomic manifest rewrite when a moved keeper has a unique identity match,
//! and projects virtual `tracks` + `track_refs` rows in one DB transaction.
//! Corrupt manifests are ignored with a warning and never overwritten.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::db::{Db, ReferenceProjection, TrackReferenceRow};
use crate::error::Result;
use crate::model::Track;
use crate::references::manifest::{read_manifest_raw, write_manifest_bytes_atomic};
use crate::references::{
    AlbumReferenceEntry, AlbumReferenceManifest, INVALID_AMBIGUOUS, INVALID_CHAIN,
    INVALID_KEEPER_CHANGED, INVALID_KEEPER_MISSING, INVALID_MANIFEST_UNWRITABLE,
    INVALID_VIRTUAL_COLLISION, ReferenceIdentity, ReferenceState, relative_path, resolve_entry,
};
use crate::slim::identity::identity_for_kind;

/// Bounded candidate duration window when a keeper moved externally. Keeps
/// identity computation limited to tracks close to the declared duration.
const CANDIDATE_DURATION_WINDOW_MS: u64 = 2_000;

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

fn path_key(path: &Path) -> String {
    let normalized = normalize_lexical(path).to_string_lossy().into_owned();
    #[cfg(windows)]
    {
        normalized.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        normalized
    }
}

fn under_roots(path: &Path, roots: &[PathBuf]) -> bool {
    let normalized = normalize_lexical(path);
    roots.iter().any(|root| {
        let root_norm = normalize_lexical(root);
        normalized.starts_with(&root_norm)
    })
}

fn canonical_under_roots(canonical: &Path, canonical_roots: &[PathBuf]) -> bool {
    canonical_roots
        .iter()
        .any(|root| canonical.starts_with(root) && canonical != root)
}

fn verify_identity(path: &Path, identity: &ReferenceIdentity) -> bool {
    let cancel = || false;
    match identity_for_kind(path, identity.duration_ms, identity.kind, &cancel) {
        Ok(Some(computed)) => {
            computed.kind == identity.kind
                && computed.algorithm == identity.algorithm
                && computed.value == identity.value
        }
        _ => false,
    }
}

struct LoadedManifest {
    path: PathBuf,
    album_dir: PathBuf,
    raw_before: Vec<u8>,
    manifest: AlbumReferenceManifest,
}

struct ResolvedEntry {
    state: ReferenceState,
    keeper_path: String,
    invalid_code: Option<String>,
    invalid_detail: Option<String>,
    repoint_to: Option<PathBuf>,
}

struct CandidateTrack {
    canonical: PathBuf,
    duration_ms: u64,
}

fn candidate_tracks(
    db: &Db,
    roots: &[PathBuf],
    declared_keys: &HashSet<String>,
) -> Result<(Vec<CandidateTrack>, HashMap<String, Track>)> {
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    let tracks = db.list_tracks()?;
    let mut physical_by_canonical: HashMap<String, Track> = HashMap::new();
    let mut candidates: Vec<CandidateTrack> = Vec::new();
    let mut seen_canonical: HashSet<String> = HashSet::new();
    for track in tracks {
        if track.is_reference() {
            continue;
        }
        let path = Path::new(&track.path);
        if declared_keys.contains(&path_key(path)) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(path) else {
            continue;
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            continue;
        }
        let Ok(canonical) = fs::canonicalize(path) else {
            continue;
        };
        if !canonical_under_roots(&canonical, &canonical_roots) {
            continue;
        }
        let key = path_key(&canonical);
        physical_by_canonical.insert(key.clone(), track.clone());
        if seen_canonical.insert(key.clone()) {
            candidates.push(CandidateTrack {
                canonical,
                duration_ms: track.duration_ms,
            });
        }
    }
    Ok((candidates, physical_by_canonical))
}

fn keeper_file_version(path: &Path) -> (u64, i64) {
    let Ok(metadata) = fs::metadata(path) else {
        return (0, 0);
    };
    if !metadata.is_file() || metadata.len() == 0 {
        return (0, 0);
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0);
    (metadata.len(), mtime)
}

/// Scan quick path: unchanged keeper size+mtime (and the same identity/path)
/// skips audio identity decoding; any change falls back to full resolution.
fn quick_active_keeper(
    entry: &AlbumReferenceEntry,
    album_dir: &Path,
    roots: &[PathBuf],
    existing: Option<&&TrackReferenceRow>,
) -> Option<String> {
    let row = existing?;
    if row.state != ReferenceState::Active || row.identity != entry.identity {
        return None;
    }
    if row.keeper_size == 0 || row.keeper_mtime == 0 {
        return None;
    }
    let raw = normalize_lexical(&album_dir.join(&entry.keeper));
    let metadata = fs::symlink_metadata(&raw).ok()?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return None;
    }
    let size = metadata.len();
    if size == 0 || size != row.keeper_size {
        return None;
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64)?;
    if mtime != row.keeper_mtime {
        return None;
    }
    let canonical = fs::canonicalize(&raw).ok()?;
    if canonical.to_string_lossy() != row.keeper_path {
        return None;
    }
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    canonical_under_roots(&canonical, &canonical_roots).then(|| row.keeper_path.clone())
}

fn unique_repoint_candidate(
    entry: &AlbumReferenceEntry,
    candidates: &[CandidateTrack],
    roots: &[PathBuf],
    virtual_path: &Path,
    identity_cache: &mut HashMap<(String, u8, u16, u64), Option<[u8; 32]>>,
) -> std::result::Result<Option<PathBuf>, Vec<PathBuf>> {
    let cancel = || false;
    let mut matches: Vec<PathBuf> = Vec::new();
    let virtual_key = path_key(virtual_path);
    for candidate in candidates {
        if path_key(&candidate.canonical) == virtual_key {
            continue;
        }
        let walk = entry.identity.duration_ms.abs_diff(candidate.duration_ms);
        if walk > CANDIDATE_DURATION_WINDOW_MS {
            continue;
        }
        let cache_key = (
            path_key(&candidate.canonical),
            entry.identity.kind.as_u8(),
            entry.identity.algorithm.id(),
            entry.identity.duration_ms,
        );
        let value = *identity_cache.entry(cache_key).or_insert_with(|| {
            match identity_for_kind(
                &candidate.canonical,
                entry.identity.duration_ms,
                entry.identity.kind,
                &cancel,
            ) {
                Ok(Some(identity)) => Some(identity.value),
                _ => None,
            }
        });
        if value == Some(entry.identity.value)
            && canonical_under_roots(
                &candidate.canonical,
                &roots
                    .iter()
                    .filter_map(|root| fs::canonicalize(root).ok())
                    .collect::<Vec<_>>(),
            )
        {
            matches.push(candidate.canonical.clone());
        }
    }
    matches.sort();
    matches.dedup();
    if matches.is_empty() {
        Err(Vec::new())
    } else if matches.len() == 1 {
        Ok(Some(matches.remove(0)))
    } else {
        Err(matches)
    }
}

fn virtual_track_for(
    entry: &AlbumReferenceEntry,
    virtual_path: &str,
    keeper_track: Option<&Track>,
) -> Track {
    let metadata = &entry.metadata;
    Track {
        path: virtual_path.to_string(),
        title: metadata.title.clone(),
        artist: metadata.artist.clone(),
        album: metadata.album.clone(),
        album_artist: metadata.album_artist.clone(),
        track_no: metadata.track_no,
        disc_no: metadata.disc_no,
        year: metadata.year,
        genre: metadata.genre.clone(),
        duration_ms: keeper_track
            .map(|track| track.duration_ms)
            .filter(|value| *value > 0)
            .unwrap_or(entry.identity.duration_ms),
        bitrate: keeper_track.and_then(|track| track.bitrate),
        sample_rate: keeper_track.and_then(|track| track.sample_rate),
        channels: keeper_track.and_then(|track| track.channels),
        codec: keeper_track
            .and_then(|track| track.codec.clone())
            .or_else(|| metadata.codec.clone()),
        cover_path: metadata.cover_path.clone(),
        size: 0,
        mtime: 0,
        replaygain_track_gain: keeper_track.and_then(|track| track.replaygain_track_gain),
        replaygain_track_peak: keeper_track.and_then(|track| track.replaygain_track_peak),
        replaygain_album_gain: keeper_track.and_then(|track| track.replaygain_album_gain),
        replaygain_album_peak: keeper_track.and_then(|track| track.replaygain_album_peak),
        lufs: keeper_track.and_then(|track| track.lufs),
        lufs_peak: keeper_track.and_then(|track| track.lufs_peak),
        album_lufs: keeper_track.and_then(|track| track.album_lufs),
        album_lufs_peak: keeper_track.and_then(|track| track.album_lufs_peak),
        reference: None,
        ..Track::default()
    }
}

/// Projects all declared album references under the scanned roots. Returns
/// the set of absolute virtual paths still declared by valid manifests so
/// `remove_missing` keeps those virtual rows alive (including invalid ones).
pub(super) fn project(
    db: &Db,
    roots: &[PathBuf],
    manifest_files: &[PathBuf],
) -> Result<HashSet<String>> {
    let existing_refs = db.list_track_references()?;
    let has_existing_in_scope = existing_refs.iter().any(|reference| {
        under_roots(Path::new(&reference.album_manifest), roots)
            || under_roots(Path::new(&reference.virtual_path), roots)
    });
    if manifest_files.is_empty() && !has_existing_in_scope {
        return Ok(HashSet::new());
    }

    let mut loaded: Vec<LoadedManifest> = Vec::new();
    let mut declared_paths: HashSet<String> = HashSet::new();
    let mut declared_keys: HashSet<String> = HashSet::new();
    for manifest_path in manifest_files {
        let raw = match read_manifest_raw(manifest_path) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(error) => {
                tracing::warn!(
                    "album reference manifest {}: {error}",
                    manifest_path.display()
                );
                continue;
            }
        };
        let manifest = match AlbumReferenceManifest::from_bytes(&raw) {
            Ok(manifest) => manifest,
            Err(error) => {
                tracing::warn!(
                    "album reference manifest {}: invalid format: {error}",
                    manifest_path.display()
                );
                continue;
            }
        };
        if let Err(error) = manifest.validate() {
            tracing::warn!(
                "album reference manifest {}: validation failed: {error}",
                manifest_path.display()
            );
            continue;
        }
        let Some(album_dir) = manifest_path.parent().map(Path::to_path_buf) else {
            continue;
        };
        for entry in &manifest.entries {
            let virtual_abs = normalize_lexical(&album_dir.join(&entry.path));
            declared_keys.insert(path_key(&virtual_abs));
            declared_paths.insert(virtual_abs.to_string_lossy().into_owned());
        }
        loaded.push(LoadedManifest {
            path: manifest_path.clone(),
            album_dir,
            raw_before: raw,
            manifest,
        });
    }

    let (candidates, physical_by_canonical) = candidate_tracks(db, roots, &declared_keys)?;
    let now = crate::metadata::util::now_secs() as i64;
    let mut identity_cache: HashMap<(String, u8, u16, u64), Option<[u8; 32]>> = HashMap::new();
    let existing_by_id: HashMap<&str, &TrackReferenceRow> = existing_refs
        .iter()
        .map(|reference| (reference.id.as_str(), reference))
        .collect();

    let mut resolutions: Vec<Vec<ResolvedEntry>> = Vec::with_capacity(loaded.len());
    for manifest_ctx in &loaded {
        let mut manifest_resolutions = Vec::with_capacity(manifest_ctx.manifest.entries.len());
        for entry in &manifest_ctx.manifest.entries {
            let virtual_abs = normalize_lexical(&manifest_ctx.album_dir.join(&entry.path));
            let virtual_text = virtual_abs.to_string_lossy().into_owned();
            let keeper_raw = normalize_lexical(&manifest_ctx.album_dir.join(&entry.keeper));
            if fs::symlink_metadata(&virtual_abs).is_ok() {
                manifest_resolutions.push(ResolvedEntry {
                    state: ReferenceState::Invalid,
                    keeper_path: keeper_raw.to_string_lossy().into_owned(),
                    invalid_code: Some(INVALID_VIRTUAL_COLLISION.into()),
                    invalid_detail: Some(format!(
                        "real file occupies virtual reference path: {virtual_text}"
                    )),
                    repoint_to: None,
                });
                continue;
            }
            if declared_keys.contains(&path_key(&keeper_raw)) {
                manifest_resolutions.push(ResolvedEntry {
                    state: ReferenceState::Invalid,
                    keeper_path: keeper_raw.to_string_lossy().into_owned(),
                    invalid_code: Some(INVALID_CHAIN.into()),
                    invalid_detail: Some(
                        "reference keeper points at another virtual reference path".into(),
                    ),
                    repoint_to: None,
                });
                continue;
            }
            if let Some(keeper) = quick_active_keeper(
                entry,
                &manifest_ctx.album_dir,
                roots,
                existing_by_id.get(entry.id_hex().as_str()),
            ) {
                manifest_resolutions.push(ResolvedEntry {
                    state: ReferenceState::Active,
                    keeper_path: keeper,
                    invalid_code: None,
                    invalid_detail: None,
                    repoint_to: None,
                });
                continue;
            }
            let resolution = resolve_entry(&manifest_ctx.path, entry, roots, |path, identity| {
                verify_identity(path, identity)
            });
            if resolution.is_active() {
                manifest_resolutions.push(ResolvedEntry {
                    state: ReferenceState::Active,
                    keeper_path: resolution.keeper_path.unwrap_or_default(),
                    invalid_code: None,
                    invalid_detail: None,
                    repoint_to: None,
                });
                continue;
            }
            match resolution.invalid_code.as_deref() {
                Some(INVALID_KEEPER_MISSING) | Some(INVALID_KEEPER_CHANGED) => {
                    match unique_repoint_candidate(
                        entry,
                        &candidates,
                        roots,
                        &virtual_abs,
                        &mut identity_cache,
                    ) {
                        Ok(Some(candidate)) => {
                            manifest_resolutions.push(ResolvedEntry {
                                state: ReferenceState::Active,
                                keeper_path: candidate.to_string_lossy().into_owned(),
                                invalid_code: None,
                                invalid_detail: None,
                                repoint_to: Some(candidate),
                            });
                        }
                        Err(matches) if !matches.is_empty() => {
                            let detail = matches
                                .iter()
                                .take(4)
                                .map(|path| path.display().to_string())
                                .collect::<Vec<_>>()
                                .join(", ");
                            manifest_resolutions.push(ResolvedEntry {
                                state: ReferenceState::Invalid,
                                keeper_path: keeper_raw.to_string_lossy().into_owned(),
                                invalid_code: Some(INVALID_AMBIGUOUS.into()),
                                invalid_detail: Some(format!(
                                    "multiple physical tracks match the reference identity: {detail}"
                                )),
                                repoint_to: None,
                            });
                        }
                        _ => {
                            manifest_resolutions.push(ResolvedEntry {
                                state: ReferenceState::Invalid,
                                keeper_path: keeper_raw.to_string_lossy().into_owned(),
                                invalid_code: resolution.invalid_code,
                                invalid_detail: resolution.invalid_detail,
                                repoint_to: None,
                            });
                        }
                    }
                }
                _ => manifest_resolutions.push(ResolvedEntry {
                    state: ReferenceState::Invalid,
                    keeper_path: keeper_raw.to_string_lossy().into_owned(),
                    invalid_code: resolution.invalid_code,
                    invalid_detail: resolution.invalid_detail,
                    repoint_to: None,
                }),
            }
        }
        resolutions.push(manifest_resolutions);
    }

    // Atomically rewrite manifests for unique unique-identity repoints. A
    // conflict/failed write keeps the old manifest and marks those entries
    // invalid instead of creating a DB/manifest split.
    for (manifest_index, manifest_ctx) in loaded.iter().enumerate() {
        let repoint_indexes: Vec<usize> = resolutions[manifest_index]
            .iter()
            .enumerate()
            .filter_map(|(index, resolution)| resolution.repoint_to.as_ref().map(|_| index))
            .collect();
        if repoint_indexes.is_empty() {
            continue;
        }
        let Some(manifest_dir) = manifest_ctx.path.parent() else {
            for index in repoint_indexes {
                mark_manifest_unwritable(
                    &mut resolutions[manifest_index][index],
                    "manifest path has no album directory",
                );
            }
            continue;
        };
        let manifest_dir =
            fs::canonicalize(manifest_dir).unwrap_or_else(|_| manifest_dir.to_path_buf());
        let mut next = manifest_ctx.manifest.clone();
        let mut rewrite_error = None;
        for &index in &repoint_indexes {
            let entry = &manifest_ctx.manifest.entries[index];
            let candidate = resolutions[manifest_index][index]
                .repoint_to
                .clone()
                .expect("repoint candidate");
            match relative_path(&manifest_dir, &candidate) {
                Ok(relative) => {
                    if let Some(target) = next.entries.iter_mut().find(|item| item.id == entry.id) {
                        target.keeper = relative;
                    } else {
                        rewrite_error = Some("manifest entry disappeared".to_string());
                        break;
                    }
                }
                Err(error) => {
                    rewrite_error = Some(error.to_string());
                    break;
                }
            }
        }
        if rewrite_error.is_none() {
            next.updated_at = now;
            if let Err(error) = next.validate() {
                rewrite_error = Some(error.to_string());
            } else {
                match next.to_bytes() {
                    Ok(bytes) => match read_manifest_raw(&manifest_ctx.path) {
                        Ok(Some(current)) if current == manifest_ctx.raw_before => {
                            if let Err(error) =
                                write_manifest_bytes_atomic(&manifest_ctx.path, &bytes)
                            {
                                rewrite_error = Some(error.to_string());
                            }
                        }
                        Ok(_) => {
                            rewrite_error =
                                Some("manifest was modified externally during scan".into());
                        }
                        Err(error) => rewrite_error = Some(error.to_string()),
                    },
                    Err(error) => rewrite_error = Some(error.to_string()),
                }
            }
        }
        if let Some(detail) = rewrite_error {
            tracing::warn!(
                "album reference repoint failed for {}: {detail}",
                manifest_ctx.path.display()
            );
            for index in repoint_indexes {
                mark_manifest_unwritable(&mut resolutions[manifest_index][index], &detail);
                if let Some(entry) = manifest_ctx.manifest.entries.get(index) {
                    let raw_keeper = normalize_lexical(&manifest_ctx.album_dir.join(&entry.keeper));
                    resolutions[manifest_index][index].keeper_path =
                        raw_keeper.to_string_lossy().into_owned();
                }
            }
        }
    }

    let mut projection = ReferenceProjection {
        tracks: Vec::new(),
        references: Vec::new(),
        stale_reference_ids: Vec::new(),
        stale_track_paths: Vec::new(),
    };
    let mut planned_ref_ids: HashSet<String> = HashSet::new();
    let mut planned_virtual_paths: HashSet<String> = HashSet::new();
    let mut declared_paths_all: HashSet<String> = HashSet::new();

    for (manifest_index, manifest_ctx) in loaded.iter().enumerate() {
        for (entry_index, entry) in manifest_ctx.manifest.entries.iter().enumerate() {
            let resolution = &resolutions[manifest_index][entry_index];
            let virtual_abs = normalize_lexical(&manifest_ctx.album_dir.join(&entry.path));
            let virtual_path = virtual_abs.to_string_lossy().into_owned();
            declared_paths_all.insert(virtual_path.clone());
            let id = entry.id_hex();
            let collision = resolution.invalid_code.as_deref() == Some(INVALID_VIRTUAL_COLLISION);

            if collision {
                // Physical file wins. Only project an invalid tracker row if
                // the physical track exists (FK); never overwrite its Track.
                if db.has_track_path(&virtual_path)? {
                    planned_ref_ids.insert(id.clone());
                    planned_virtual_paths.insert(virtual_path.clone());
                    let created_at = existing_by_id
                        .get(id.as_str())
                        .map(|reference| reference.created_at)
                        .unwrap_or(now);
                    let (keeper_size, keeper_mtime) =
                        keeper_file_version(Path::new(&resolution.keeper_path));
                    projection.references.push(TrackReferenceRow {
                        id,
                        virtual_path: virtual_path.clone(),
                        album_manifest: manifest_ctx.path.to_string_lossy().into_owned(),
                        album_dir: manifest_ctx.album_dir.to_string_lossy().into_owned(),
                        keeper_path: resolution.keeper_path.clone(),
                        keeper_size,
                        keeper_mtime,
                        identity: entry.identity,
                        state: ReferenceState::Invalid,
                        invalid_code: resolution.invalid_code.clone(),
                        invalid_detail: resolution.invalid_detail.clone(),
                        checked_at: now,
                        created_at,
                        updated_at: now,
                    });
                } else {
                    tracing::warn!(
                        "album reference collision at non-indexed path {}; keeping manifest untouched",
                        virtual_path
                    );
                }
                continue;
            }

            planned_ref_ids.insert(id.clone());
            planned_virtual_paths.insert(virtual_path.clone());
            let created_at = existing_by_id
                .get(id.as_str())
                .map(|reference| reference.created_at)
                .unwrap_or(now);
            let keeper_key = path_key(Path::new(&resolution.keeper_path));
            let keeper_track = physical_by_canonical.get(&keeper_key);
            projection
                .tracks
                .push(virtual_track_for(entry, &virtual_path, keeper_track));
            let (keeper_size, keeper_mtime) =
                keeper_file_version(Path::new(&resolution.keeper_path));
            projection.references.push(TrackReferenceRow {
                id,
                virtual_path,
                album_manifest: manifest_ctx.path.to_string_lossy().into_owned(),
                album_dir: manifest_ctx.album_dir.to_string_lossy().into_owned(),
                keeper_path: resolution.keeper_path.clone(),
                keeper_size,
                keeper_mtime,
                identity: entry.identity,
                state: resolution.state,
                invalid_code: resolution.invalid_code.clone(),
                invalid_detail: resolution.invalid_detail.clone(),
                checked_at: now,
                created_at,
                updated_at: now,
            });
        }
    }

    let mut stale_ref_ids: HashSet<String> = HashSet::new();
    let mut stale_tracks: HashSet<String> = HashSet::new();
    for reference in &existing_refs {
        let in_scope = under_roots(Path::new(&reference.album_manifest), roots)
            || under_roots(Path::new(&reference.virtual_path), roots);
        if !in_scope {
            continue;
        }
        let id_still_planned = planned_ref_ids.contains(&reference.id);
        if !id_still_planned {
            stale_ref_ids.insert(reference.id.clone());
        }
        let path_still_used = planned_virtual_paths.contains(&reference.virtual_path)
            || declared_paths_all.contains(&reference.virtual_path);
        if !path_still_used && !Path::new(&reference.virtual_path).is_file() {
            stale_tracks.insert(reference.virtual_path.clone());
        } else if id_still_planned
            && !planned_virtual_paths.contains(&reference.virtual_path)
            && !Path::new(&reference.virtual_path).is_file()
        {
            // Same reference id moved to a new virtual path in the manifest.
            stale_tracks.insert(reference.virtual_path.clone());
        }
    }
    projection.stale_reference_ids = stale_ref_ids.into_iter().collect();
    projection.stale_reference_ids.sort();
    projection.stale_track_paths = stale_tracks
        .into_iter()
        .filter(|path| {
            !declared_paths_all.contains(path)
                && !planned_virtual_paths.contains(path)
                && !Path::new(path).is_file()
        })
        .collect();
    projection.stale_track_paths.sort();

    if !projection.tracks.is_empty()
        || !projection.references.is_empty()
        || !projection.stale_reference_ids.is_empty()
        || !projection.stale_track_paths.is_empty()
    {
        db.project_track_references(&projection)?;
    }
    Ok(declared_paths_all)
}

fn mark_manifest_unwritable(resolution: &mut ResolvedEntry, detail: &str) {
    resolution.state = ReferenceState::Invalid;
    resolution.invalid_code = Some(INVALID_MANIFEST_UNWRITABLE.into());
    resolution.invalid_detail = Some(detail.to_string());
    resolution.repoint_to = None;
}

#[cfg(test)]
mod tests;
