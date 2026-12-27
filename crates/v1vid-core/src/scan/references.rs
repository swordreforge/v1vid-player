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

use crate::api::dto::{ReferenceManifestVerify, ReferenceVerifyEntry, ReferenceVerifyReport};
use crate::db::{Db, ReferenceProjection, TrackReferenceRow};
use crate::error::Result;
use crate::model::Track;
use crate::references::manifest::{
    ALBUM_REFS_FILE_NAME, read_manifest_raw, write_manifest_bytes_atomic,
};
use crate::references::{
    AlbumReferenceEntry, AlbumReferenceManifest, INVALID_AMBIGUOUS, INVALID_CHAIN,
    INVALID_KEEPER_CHANGED, INVALID_KEEPER_MISSING, INVALID_MANIFEST_UNWRITABLE,
    INVALID_VIRTUAL_COLLISION, ReferenceIdentity, ReferenceState, relative_path, resolve_entry,
};
use crate::slim::identity::identity_for_kind;

/// Bounded candidate duration window when a keeper moved externally. Keeps
/// identity computation limited to tracks close to the declared duration.
const CANDIDATE_DURATION_WINDOW_MS: u64 = 2_000;
/// Defensive upper bound on candidate tracks scanned for one unresolved
/// reference. Exceeding it reports ambiguity instead of guessing or decoding
/// an unbounded candidate set.
const MAX_REPOINT_CANDIDATES: usize = 256;

type IdentityCache = HashMap<(String, u8, u16, u64), Option<[u8; 32]>>;

#[cfg(test)]
thread_local! {
    static IDENTITY_COMPUTATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_identity_computations() {
    IDENTITY_COMPUTATIONS.with(|count| count.set(0));
}

#[cfg(test)]
fn identity_computations() -> usize {
    IDENTITY_COMPUTATIONS.with(|count| count.get())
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

/// Computes (or reuses) one audio identity for `path` and compares it to the
/// manifest declaration. Scanning multiple entries that share a keeper decodes
/// its audio once per scan, and an unchanged keeper is skipped by the quick
/// path before reaching here.
fn compute_identity_cached(
    cache: &mut IdentityCache,
    path: &Path,
    identity: &ReferenceIdentity,
) -> Option<[u8; 32]> {
    let key = (
        path_key(path),
        identity.kind.as_u8(),
        identity.algorithm.id(),
        identity.duration_ms,
    );
    if let Some(value) = cache.get(&key) {
        return *value;
    }
    #[cfg(test)]
    IDENTITY_COMPUTATIONS.with(|count| count.set(count.get() + 1));
    let cancel = || false;
    let value = match identity_for_kind(path, identity.duration_ms, identity.kind, &cancel) {
        Ok(Some(computed))
            if computed.kind == identity.kind && computed.algorithm == identity.algorithm =>
        {
            Some(computed.value)
        }
        _ => None,
    };
    cache.insert(key, value);
    value
}

fn identity_matches(computed: Option<[u8; 32]>, identity: &ReferenceIdentity) -> bool {
    computed == Some(identity.value)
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
    let raw_text = raw.to_string_lossy().into_owned();
    if path_key(&raw) != path_key(Path::new(&row.keeper_path)) {
        return None;
    }
    let canonical = fs::canonicalize(&raw).ok()?;
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    canonical_under_roots(&canonical, &canonical_roots).then_some(raw_text)
}

enum RepointLookup {
    Match(PathBuf),
    NoMatch,
    Ambiguous(Vec<PathBuf>),
    TooMany(usize),
}

fn unique_repoint_candidate(
    entry: &AlbumReferenceEntry,
    candidates: &[CandidateTrack],
    roots: &[PathBuf],
    virtual_path: &Path,
    identity_cache: &mut IdentityCache,
) -> RepointLookup {
    let mut matches: Vec<PathBuf> = Vec::new();
    let virtual_key = path_key(virtual_path);
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    let mut window_candidates: Vec<&CandidateTrack> = Vec::new();
    for candidate in candidates {
        if path_key(&candidate.canonical) == virtual_key {
            continue;
        }
        if entry.identity.duration_ms.abs_diff(candidate.duration_ms) > CANDIDATE_DURATION_WINDOW_MS
        {
            continue;
        }
        if window_candidates.len() >= MAX_REPOINT_CANDIDATES {
            return RepointLookup::TooMany(window_candidates.len() + 1);
        }
        window_candidates.push(candidate);
    }
    for candidate in window_candidates {
        let value = compute_identity_cached(identity_cache, &candidate.canonical, &entry.identity);
        if identity_matches(value, &entry.identity)
            && canonical_under_roots(&candidate.canonical, &canonical_roots)
        {
            matches.push(candidate.canonical.clone());
        }
    }
    matches.sort();
    matches.dedup();
    if matches.is_empty() {
        RepointLookup::NoMatch
    } else if matches.len() == 1 {
        RepointLookup::Match(matches.remove(0))
    } else {
        RepointLookup::Ambiguous(matches)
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
    let physical_by_path: HashMap<String, Track> = physical_by_canonical
        .values()
        .map(|track| (path_key(Path::new(&track.path)), track.clone()))
        .collect();
    let now = crate::metadata::util::now_secs() as i64;
    let mut identity_cache: IdentityCache = HashMap::new();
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
                let computed = compute_identity_cached(&mut identity_cache, path, identity);
                identity_matches(computed, identity)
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
                        RepointLookup::Match(candidate) => {
                            let keeper_path = physical_by_canonical
                                .get(&path_key(&candidate))
                                .map(|track| track.path.clone())
                                .unwrap_or_else(|| candidate.to_string_lossy().into_owned());
                            manifest_resolutions.push(ResolvedEntry {
                                state: ReferenceState::Active,
                                keeper_path,
                                invalid_code: None,
                                invalid_detail: None,
                                repoint_to: Some(candidate),
                            });
                        }
                        RepointLookup::Ambiguous(matches) => {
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
                        RepointLookup::TooMany(considered) => {
                            manifest_resolutions.push(ResolvedEntry {
                                state: ReferenceState::Invalid,
                                keeper_path: keeper_raw.to_string_lossy().into_owned(),
                                invalid_code: Some(INVALID_AMBIGUOUS.into()),
                                invalid_detail: Some(format!(
                                    "candidate search exceeded {MAX_REPOINT_CANDIDATES} duration-window tracks (stopped after {considered})"
                                )),
                                repoint_to: None,
                            });
                        }
                        RepointLookup::NoMatch => {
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
            let keeper_track = physical_by_path.get(&keeper_key);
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

struct VerifyManifest {
    path: PathBuf,
    album_dir: PathBuf,
    manifest: AlbumReferenceManifest,
}

struct RetrievedEntry {
    state: ReferenceState,
    keeper_path: String,
    invalid_code: Option<String>,
    invalid_detail: Option<String>,
}

fn resolve_entry_read_only(
    manifest_file: &Path,
    entry: &AlbumReferenceEntry,
    roots: &[PathBuf],
    declared_keys: &HashSet<String>,
    identity_cache: &mut IdentityCache,
) -> RetrievedEntry {
    let album_dir = manifest_file.parent().unwrap_or_else(|| Path::new("."));
    let virtual_abs = normalize_lexical(&album_dir.join(&entry.path));
    let keeper_raw = normalize_lexical(&album_dir.join(&entry.keeper));
    if fs::symlink_metadata(&virtual_abs).is_ok() {
        return RetrievedEntry {
            state: ReferenceState::Invalid,
            keeper_path: keeper_raw.to_string_lossy().into_owned(),
            invalid_code: Some(INVALID_VIRTUAL_COLLISION.into()),
            invalid_detail: Some(format!(
                "real file occupies virtual reference path: {}",
                virtual_abs.display()
            )),
        };
    }
    if declared_keys.contains(&path_key(&keeper_raw)) {
        return RetrievedEntry {
            state: ReferenceState::Invalid,
            keeper_path: keeper_raw.to_string_lossy().into_owned(),
            invalid_code: Some(INVALID_CHAIN.into()),
            invalid_detail: Some(
                "reference keeper points at another virtual reference path".into(),
            ),
        };
    }
    let resolution = resolve_entry(manifest_file, entry, roots, |path, identity| {
        let computed = compute_identity_cached(identity_cache, path, identity);
        identity_matches(computed, identity)
    });
    if resolution.is_active() {
        RetrievedEntry {
            state: ReferenceState::Active,
            keeper_path: resolution.keeper_path.unwrap_or_default(),
            invalid_code: None,
            invalid_detail: None,
        }
    } else {
        RetrievedEntry {
            state: ReferenceState::Invalid,
            keeper_path: keeper_raw.to_string_lossy().into_owned(),
            invalid_code: resolution.invalid_code,
            invalid_detail: resolution.invalid_detail,
        }
    }
}

/// Read-only diagnostic used by `library.refs.verify` / `ctl refs verify`.
/// It discovers manifests under the configured roots, decodes and resolves
/// every declaration without rewriting manifests or DB rows, and compares the
/// result with the current `track_refs` projection.
pub(crate) fn verify_references(db: &Db, roots: &[PathBuf]) -> Result<ReferenceVerifyReport> {
    let mut manifest_files: Vec<PathBuf> = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        for entry in walkdir::WalkDir::new(root)
            .follow_links(false)
            .into_iter()
            .filter_map(std::result::Result::ok)
        {
            if entry.file_type().is_file()
                && entry.file_name().to_str() == Some(ALBUM_REFS_FILE_NAME)
            {
                manifest_files.push(entry.path().to_path_buf());
            }
        }
    }
    manifest_files.sort();
    manifest_files.dedup();

    let mut manifests = Vec::new();
    let mut loaded: Vec<VerifyManifest> = Vec::new();
    let mut declared_keys: HashSet<String> = HashSet::new();
    let mut invalid_manifests = 0usize;
    for path in manifest_files {
        let manifest_text = path.to_string_lossy().into_owned();
        match read_manifest_raw(&path) {
            Ok(Some(raw)) => match AlbumReferenceManifest::from_bytes(&raw) {
                Ok(manifest) => match manifest.validate() {
                    Ok(()) => {
                        if let Some(album_dir) = path.parent().map(Path::to_path_buf) {
                            for entry in &manifest.entries {
                                declared_keys.insert(path_key(&normalize_lexical(
                                    &album_dir.join(&entry.path),
                                )));
                            }
                            manifests.push(ReferenceManifestVerify {
                                manifest: manifest_text,
                                valid: true,
                                entries: manifest.entries.len(),
                                error: None,
                            });
                            loaded.push(VerifyManifest {
                                path,
                                album_dir,
                                manifest,
                            });
                        }
                    }
                    Err(error) => {
                        invalid_manifests += 1;
                        manifests.push(ReferenceManifestVerify {
                            manifest: manifest_text,
                            valid: false,
                            entries: manifest.entries.len(),
                            error: Some(error.to_string()),
                        });
                    }
                },
                Err(error) => {
                    invalid_manifests += 1;
                    manifests.push(ReferenceManifestVerify {
                        manifest: manifest_text,
                        valid: false,
                        entries: 0,
                        error: Some(error.to_string()),
                    });
                }
            },
            Ok(None) => {}
            Err(error) => {
                invalid_manifests += 1;
                manifests.push(ReferenceManifestVerify {
                    manifest: manifest_text,
                    valid: false,
                    entries: 0,
                    error: Some(error.to_string()),
                });
            }
        }
    }

    let db_refs = db.list_track_references()?;
    let db_by_id: HashMap<&str, &TrackReferenceRow> =
        db_refs.iter().map(|row| (row.id.as_str(), row)).collect();
    let mut declared_ids: HashSet<String> = HashSet::new();
    let mut identity_cache = IdentityCache::new();
    let mut entries = Vec::new();
    let mut active = 0usize;
    let mut invalid = 0usize;
    for manifest in &loaded {
        for entry in &manifest.manifest.entries {
            let id = entry.id_hex();
            declared_ids.insert(id.clone());
            let resolved = resolve_entry_read_only(
                &manifest.path,
                entry,
                roots,
                &declared_keys,
                &mut identity_cache,
            );
            match resolved.state {
                ReferenceState::Active => active += 1,
                ReferenceState::Invalid => invalid += 1,
            }
            let row = db_by_id.get(id.as_str()).copied();
            let indexed = row.is_some();
            let indexed_state = row.map(|row| row.state.as_str().to_string());
            let matches_db = row.is_some_and(|row| {
                row.state == resolved.state
                    && row.invalid_code == resolved.invalid_code
                    && row.keeper_path == resolved.keeper_path
            });
            let virtual_path = normalize_lexical(&manifest.album_dir.join(&entry.path))
                .to_string_lossy()
                .into_owned();
            entries.push(ReferenceVerifyEntry {
                manifest: manifest.path.to_string_lossy().into_owned(),
                id,
                path: virtual_path,
                keeper: resolved.keeper_path,
                state: resolved.state.as_str().to_string(),
                invalid_code: resolved.invalid_code,
                invalid_detail: resolved.invalid_detail,
                indexed,
                indexed_state,
                matches_db,
            });
        }
    }

    let mut db_only: Vec<_> = db_refs
        .iter()
        .filter(|row| !declared_ids.contains(&row.id))
        .map(crate::references::manage::reference_info)
        .collect();
    db_only.sort_by(|left, right| {
        (left.path.as_str(), left.id.as_str()).cmp(&(right.path.as_str(), right.id.as_str()))
    });
    let missing_from_db = entries.iter().filter(|entry| !entry.indexed).count();
    let db_mismatches = entries
        .iter()
        .filter(|entry| entry.indexed && !entry.matches_db)
        .count();
    let problems = invalid_manifests + invalid + missing_from_db + db_only.len() + db_mismatches;
    Ok(ReferenceVerifyReport {
        revision: db.library_revision(),
        manifests,
        entries,
        db_only,
        active,
        invalid,
        missing_from_db,
        db_mismatches,
        problems,
    })
}

#[cfg(test)]
mod tests;
