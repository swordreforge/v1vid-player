//! User-initiated, classification-based file relocation with dry-run plans,
//! conflict checks, persistent journals and rollback.
//!
//! This module is independent from the vocal classification job. It only moves
//! files when the user confirms a previously previewed plan token while
//! playback is stopped, and it updates SQLite/player paths in step with the
//! filesystem operations.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::album;
use crate::api::dto::{
    OrganizeAction, OrganizeJournalSummary, OrganizeMode, OrganizePlan, OrganizePlanEntry,
    OrganizePlanFile, OrganizeStatus, OrganizeSummary, VocalClass, VocalEntry, VocalSource,
};
use crate::cue;
use crate::db::{
    AlbumKeyDelete, AlbumKeyMove, Db, OrganizeProbeRow, StoredAlbumVocal, TrackPathMove,
};
use crate::error::{Error, Result};
use crate::model::{PlaybackStatus, Track};
use crate::paths;
use crate::player::Player;

pub const CATEGORY_VOCAL: &str = "人声";
pub const CATEGORY_INSTRUMENTAL: &str = "纯音乐";
pub const CATEGORY_UNKNOWN: &str = "未判定";

const JOURNAL_KEEP: usize = 50;
const APPLY_BATCH_MAX_UNITS: usize = 2048;
const JOURNAL_FORMAT: &str = "v1vid-organize-journal";
const JOURNAL_VERSION: u32 = 4;
const LEGACY_INTEGRITY_JOURNAL_VERSION: u32 = 2;

fn legacy_journal_version() -> u32 {
    1
}

/// One physical file move inside a journal.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct JournalFile {
    source: String,
    target: String,
    /// `audio`, `cue`, `lrc`, `cover`, or `album`.
    kind: String,
    /// Copy instead of move (shared cover image); rollback removes the copy.
    #[serde(default)]
    copy: bool,
    /// `planned` or `moved`; recovery also verifies the filesystem, so a
    /// crash between the move and a journal checkpoint is still recoverable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_size: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_mtime: Option<i64>,
    /// Content fingerprint for copied files (shared covers), used so rollback
    /// never deletes a replacement the user put at the copy target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    content_hash: Option<String>,
}

/// One embedded Album-tag rewrite bound to an organizer split/rename.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct JournalTagWrite {
    /// Path where the tag is written (after the file/directory move).
    path: String,
    /// Path before the move; rollback falls back to this if files were already
    /// moved back by an interrupted rollback.
    source_path: String,
    format: String,
    #[serde(default)]
    old_album: Option<String>,
    new_album: String,
    before_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    after_hash: Option<String>,
    /// `planned`, `written` or `restored`.
    state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    error: Option<String>,
}

pub(crate) type PlannedTagWrite = JournalTagWrite;

/// Persistent record of one apply operation, enough to restore files and DB
/// paths in reverse.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrganizeJournal {
    /// Envelope format marker; empty only for legacy pre-v2 journals.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    /// Journal schema version (2 adds integrity fields and recovery state).
    #[serde(default = "legacy_journal_version")]
    pub version: u32,
    /// FNV-1a of the journal with `checksum` cleared; legacy journals have none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub checksum: String,
    pub id: String,
    /// Shared by every batch of one multi-batch apply/rollback operation.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub operation_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_index: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_total: Option<usize>,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back` or `rolled_back`.
    pub state: String,
    /// Coarse progress checkpoint inside `applying`/`rolling_back`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    pub files: Vec<JournalFile>,
    pub tracks: Vec<TrackPathMove>,
    /// Album-level row key/state moves; empty for legacy file-mode journals.
    #[serde(default)]
    pub albums: Vec<AlbumKeyMove>,
    /// Legacy `album_vocal` rows retired by a mixed-album split.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub album_deletes: Vec<AlbumKeyDelete>,
    /// Embedded `(Instrumental)` Album-tag writes with CAS hashes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<JournalTagWrite>,
    pub bytes: u64,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    /// Source album directories to prune when empty after a split apply.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cleanup_dirs: Vec<String>,
    /// Target album directories to prune when empty after a rollback.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rollback_cleanup_dirs: Vec<String>,
}

impl OrganizeJournal {
    fn summary(&self) -> OrganizeJournalSummary {
        OrganizeJournalSummary {
            id: self.id.clone(),
            created_at: self.created_at,
            updated_at: self.updated_at,
            state: self.state.clone(),
            files: self.files.len(),
            tracks: self.tracks.len(),
            bytes: self.bytes,
            error: self.error.clone(),
        }
    }

    fn audio_moves(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .filter(|file| file.kind == "audio")
            .map(|file| (file.source.clone(), file.target.clone()))
            .collect()
    }
}

/// One file move prepared for a plan entry.
#[derive(Debug, Clone)]
pub(crate) struct PlannedFile {
    source: PathBuf,
    target: PathBuf,
    kind: &'static str,
    copy: bool,
}

/// All internal details for one movable media file.
#[derive(Debug, Clone)]
pub(crate) struct PlannedMove {
    root: PathBuf,
    files: Vec<PlannedFile>,
    tracks: Vec<TrackPathMove>,
    tags: Vec<PlannedTagWrite>,
}

/// One complete album directory prepared for a move.
#[derive(Debug, Clone)]
pub(crate) struct PlannedAlbumMove {
    root: PathBuf,
    source_dir: PathBuf,
    target_dir: PathBuf,
    bytes: u64,
    file_count: usize,
    tracks: Vec<TrackPathMove>,
    tags: Vec<PlannedTagWrite>,
    album: AlbumKeyMove,
}

/// A plan plus the executable details hidden from the wire DTO.
#[derive(Debug, Clone)]
pub(crate) struct BuiltPlan {
    #[cfg_attr(not(test), allow(dead_code))]
    pub mode: OrganizeMode,
    pub public: OrganizePlan,
    pub moves: Vec<PlannedMove>,
    pub album_moves: Vec<PlannedAlbumMove>,
    pub album_deletes: Vec<AlbumKeyDelete>,
    pub cleanup_dirs: Vec<String>,
    pub rollback_cleanup_dirs: Vec<String>,
}

fn class_category(class: Option<VocalClass>) -> &'static str {
    match class {
        Some(VocalClass::Vocal) => CATEGORY_VOCAL,
        Some(VocalClass::Instrumental) => CATEGORY_INSTRUMENTAL,
        _ => CATEGORY_UNKNOWN,
    }
}

fn class_label(class: Option<VocalClass>) -> &'static str {
    match class {
        Some(VocalClass::Vocal) => "人声",
        Some(VocalClass::Instrumental) => "纯音乐",
        _ => "未判定",
    }
}

const INSTRUMENTAL_SUFFIX: &str = "(Instrumental)";

/// Album names already indicating an instrumental release keep their name
/// instead of accumulating suffixes.
fn name_marks_instrumental(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    lower.contains("instrumental")
        || lower.contains("伴奏")
        || lower.contains("纯音乐")
        || lower.contains("off vocal")
}

fn instrumental_name(name: &str) -> String {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return INSTRUMENTAL_SUFFIX.to_string();
    }
    if name_marks_instrumental(trimmed) {
        trimmed.to_string()
    } else {
        format!("{trimmed} {INSTRUMENTAL_SUFFIX}")
    }
}

fn instrumental_relative(relative: &Path) -> PathBuf {
    let name = relative
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    let renamed = instrumental_name(name);
    match relative.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(renamed),
        _ => PathBuf::from(renamed),
    }
}

fn vocal_relative(relative: &Path) -> PathBuf {
    let Some(name) = relative.file_name().and_then(|value| value.to_str()) else {
        return relative.to_path_buf();
    };
    let trimmed = name.trim_end();
    let lower = trimmed.to_ascii_lowercase();
    if !lower.ends_with("(instrumental)") || trimmed.len() <= INSTRUMENTAL_SUFFIX.len() {
        return relative.to_path_buf();
    }
    let stripped = trimmed[..trimmed.len() - INSTRUMENTAL_SUFFIX.len()].trim_end();
    if stripped.is_empty() {
        return relative.to_path_buf();
    }
    match relative.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(stripped),
        _ => PathBuf::from(stripped),
    }
}

fn instrumental_album_title(album: &str, album_dir: &Path) -> String {
    let trimmed = album.trim();
    let base = if trimmed.is_empty() {
        album_dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
    } else {
        trimmed
    };
    instrumental_name(base)
}

fn strip_category_prefix(relative: &Path) -> PathBuf {
    let mut components = relative.components();
    if let Some(first) = components.next()
        && let Some(name) = first.as_os_str().to_str()
        && matches!(
            name,
            CATEGORY_VOCAL | CATEGORY_INSTRUMENTAL | CATEGORY_UNKNOWN
        )
    {
        return components.as_path().to_path_buf();
    }
    relative.to_path_buf()
}

/// Recursively totals regular files and bytes below an album directory.
fn directory_stats(directory: &Path) -> (u64, usize) {
    let mut bytes = 0u64;
    let mut files = 0usize;
    let mut stack = vec![directory.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(path);
            } else if meta.is_file() {
                bytes = bytes.saturating_add(meta.len());
                files += 1;
            }
        }
    }
    (bytes, files)
}

/// One metadata pass per music root, like a parallel-capable walker: directory
/// subtree stats and image candidates are collected together so planning
/// never rescans the same deep tree once per album.
struct DirectoryIndex {
    stats: HashMap<PathBuf, (u64, usize)>,
    children: HashMap<PathBuf, Vec<PathBuf>>,
    images: HashMap<PathBuf, Vec<(PathBuf, bool)>>,
}

impl DirectoryIndex {
    fn build(roots: &[PathBuf]) -> Self {
        let mut index = Self {
            stats: HashMap::new(),
            children: HashMap::new(),
            images: HashMap::new(),
        };
        let mut ordered: Vec<&PathBuf> = roots.iter().collect();
        ordered.sort_by_key(|root| root.components().count());
        let mut top_roots: Vec<&PathBuf> = Vec::new();
        for root in ordered {
            if top_roots.iter().any(|kept| root.starts_with(kept)) {
                continue;
            }
            top_roots.push(root);
        }
        for root in top_roots {
            let mut stack = vec![root.clone()];
            let mut visited: Vec<PathBuf> = Vec::new();
            while let Some(directory) = stack.pop() {
                if index.stats.contains_key(&directory) {
                    continue;
                }
                let Ok(entries) = fs::read_dir(&directory) else {
                    continue;
                };
                let mut bytes = 0u64;
                let mut files = 0usize;
                let mut child_dirs: Vec<PathBuf> = Vec::new();
                let mut dir_images: Vec<(PathBuf, bool)> = Vec::new();
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(meta) = fs::symlink_metadata(&path) else {
                        continue;
                    };
                    if meta.is_dir() {
                        child_dirs.push(path.clone());
                        stack.push(path);
                    } else if meta.is_file() {
                        bytes = bytes.saturating_add(meta.len());
                        files += 1;
                        if is_image_file(&path) {
                            let named_cover = is_cover_image_name(&path);
                            dir_images.push((path, named_cover));
                        }
                    }
                }
                if !dir_images.is_empty() {
                    index.images.insert(directory.clone(), dir_images);
                }
                if !child_dirs.is_empty() {
                    index.children.insert(directory.clone(), child_dirs);
                }
                index.stats.insert(directory.clone(), (bytes, files));
                visited.push(directory);
            }
            visited.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
            for directory in visited {
                let (bytes, files) = *index.stats.get(&directory).unwrap_or(&(0, 0));
                if let Some(parent) = directory.parent()
                    && let Some(entry) = index.stats.get_mut(parent)
                {
                    entry.0 = entry.0.saturating_add(bytes);
                    entry.1 += files;
                }
            }
        }
        index
    }

    fn stats(&self, directory: &Path) -> Option<(u64, usize)> {
        self.stats.get(directory).copied()
    }

    fn cover_files(
        &self,
        tracks: &[&Track],
        source_dir: &Path,
        album_dirs: &HashSet<PathBuf>,
    ) -> Option<Vec<PathBuf>> {
        if !self.stats.contains_key(source_dir) {
            return None;
        }
        let mut named: HashSet<PathBuf> = HashSet::new();
        let mut root_generic: Vec<PathBuf> = Vec::new();
        let mut stack = vec![source_dir.to_path_buf()];
        while let Some(directory) = stack.pop() {
            if let Some(images) = self.images.get(&directory) {
                for (path, is_named_cover) in images {
                    if *is_named_cover {
                        named.insert(path.clone());
                    } else if directory == source_dir {
                        root_generic.push(path.clone());
                    }
                }
            }
            if let Some(children) = self.children.get(&directory) {
                for child in children {
                    if child != source_dir && album_dirs.contains(child) {
                        continue;
                    }
                    stack.push(child.clone());
                }
            }
        }
        for track in tracks {
            if let Some(cover) = &track.cover_path {
                let cover_path = Path::new(cover);
                if cover_path.starts_with(source_dir) && cover_path.is_file() {
                    named.insert(cover_path.to_path_buf());
                }
            }
        }
        if named.is_empty() {
            named.extend(root_generic);
        }
        let mut covers: Vec<PathBuf> = named.into_iter().collect();
        covers.sort();
        Some(covers)
    }
}

fn file_mtime_ns(meta: &fs::Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

fn extension_is(path: &Path, expected: &str) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(expected))
}

fn same_file(left: &Path, right: &Path) -> bool {
    let left = fs::canonicalize(left).unwrap_or_else(|_| left.to_path_buf());
    let right = fs::canonicalize(right).unwrap_or_else(|_| right.to_path_buf());
    left == right
}

fn containing_root<'a>(source: &Path, roots: &'a [PathBuf]) -> Option<&'a PathBuf> {
    roots
        .iter()
        .filter(|root| source.starts_with(root))
        .max_by_key(|root| root.components().count())
}

fn nearest_existing_ancestor(path: &Path) -> Option<PathBuf> {
    let mut current = path.to_path_buf();
    loop {
        if fs::symlink_metadata(&current).is_ok() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

fn path_within_os_limit(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        path.as_os_str().encode_wide().count() < 259
    }
    #[cfg(not(windows))]
    {
        path.as_os_str().as_encoded_bytes().len() < 4096
    }
}

fn find_cue_sheets(source: &Path) -> Vec<PathBuf> {
    let Some(parent) = source.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut sheets = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !extension_is(&path, "cue") {
            continue;
        }
        let Ok(Some(sheet)) = cue::load(&path) else {
            continue;
        };
        let Some(file) = sheet.spans() else {
            continue;
        };
        let Some(media) = cue::resolve_media(&path, &file.name) else {
            continue;
        };
        if same_file(&media, source) {
            sheets.push(path);
        }
    }
    sheets.sort();
    sheets
}

fn file_size(path: &Path) -> u64 {
    fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn path_stamp(path: &Path) -> (Option<u64>, Option<i64>) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return (None, None);
    };
    let size = if meta.is_file() {
        Some(meta.len())
    } else if meta.is_dir() {
        Some(0)
    } else {
        None
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs() as i64);
    (size, mtime)
}

fn hash_file_bytes(bytes: &[u8], hash: &mut u64) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
}

fn file_content_hash(path: &Path) -> Result<String> {
    let mut file = fs::File::open(path)
        .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", path.display())))?;
    let mut hash = 0xcbf29ce484222325u64;
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", path.display())))?;
        if read == 0 {
            break;
        }
        hash_file_bytes(&buffer[..read], &mut hash);
    }
    Ok(format!("{hash:016x}"))
}

#[derive(Clone)]
struct TagProbeInfo {
    format: String,
    readable: bool,
    album: Option<String>,
    error: Option<String>,
}

#[derive(Debug)]
enum TagPlanError {
    Unsupported(String),
    Other(String),
}

impl std::fmt::Display for TagPlanError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unsupported(message) | Self::Other(message) => formatter.write_str(message),
        }
    }
}

fn plan_album_tag_write_from_probe(
    source: &Path,
    final_path: &Path,
    desired_album: &str,
    probe: &TagProbeInfo,
) -> std::result::Result<Option<PlannedTagWrite>, TagPlanError> {
    let desired = desired_album.trim();
    if desired.is_empty() {
        return Ok(None);
    }
    if let Some(error) = probe.error.as_deref() {
        return Err(TagPlanError::Other(error.to_string()));
    }
    if !probe.readable {
        return Err(TagPlanError::Other(format!(
            "无法读取音频标签，不能写入专辑标签“{desired}”（{}）",
            source.display()
        )));
    }
    let old_album = probe.album.clone();
    if old_album.as_deref() == Some(desired) {
        return Ok(None);
    }
    if !crate::metadata::probe::is_writable_format(&probe.format) {
        let format = if probe.format.is_empty() {
            "未知"
        } else {
            probe.format.as_str()
        };
        return Err(TagPlanError::Unsupported(format!(
            "需要写入专辑标签“{desired}”，但格式 {format} 不支持写入：{}",
            source.display()
        )));
    }
    Ok(Some(PlannedTagWrite {
        path: final_path.to_string_lossy().into_owned(),
        source_path: source.to_string_lossy().into_owned(),
        format: probe.format.clone(),
        old_album,
        new_album: desired.to_string(),
        before_hash: String::new(),
        after_hash: None,
        state: "planned".into(),
        error: None,
    }))
}

fn plan_album_tag_write(
    source: &Path,
    final_path: &Path,
    desired_album: &str,
) -> std::result::Result<Option<PlannedTagWrite>, TagPlanError> {
    let probe = crate::metadata::probe::probe_file(source)
        .map(|proof| TagProbeInfo {
            format: proof.format,
            readable: proof.readable,
            album: proof.tags.album,
            error: None,
        })
        .unwrap_or_else(|error| TagProbeInfo {
            format: String::new(),
            readable: false,
            album: None,
            error: Some(format!(
                "读取音频标签失败，无法写入专辑标签（{}）：{error}",
                source.display()
            )),
        });
    plan_album_tag_write_from_probe(source, final_path, desired_album, &probe)
}

fn tag_temp_path(path: &Path, journal_id: &str, index: usize) -> PathBuf {
    crate::metadata::util::temp_sibling(path, &format!("org-tag-{journal_id}-{index}"))
}

fn journal_file(source: &Path, target: &Path, kind: &str, copy: bool) -> JournalFile {
    let (source_size, source_mtime) = path_stamp(source);
    let content_hash = copy.then(|| file_content_hash(source).ok()).flatten();
    JournalFile {
        source: source.to_string_lossy().into_owned(),
        target: target.to_string_lossy().into_owned(),
        kind: kind.to_string(),
        copy,
        state: "planned".into(),
        source_size,
        source_mtime,
        content_hash,
    }
}

fn remove_empty_dir_tree(directory: &Path) -> bool {
    let mut stack = vec![(directory.to_path_buf(), false)];
    let mut root_removed = false;
    while let Some((current, expanded)) = stack.pop() {
        if expanded {
            let removed = fs::remove_dir(&current).is_ok();
            if current == directory {
                root_removed = removed;
            }
            continue;
        }
        let Ok(entries) = fs::read_dir(&current) else {
            if current == directory {
                return false;
            }
            continue;
        };
        let mut children = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if let Ok(meta) = fs::symlink_metadata(&path)
                && meta.is_dir()
            {
                children.push(path);
            }
        }
        stack.push((current, true));
        for child in children {
            stack.push((child, false));
        }
    }
    root_removed
}

fn is_image_file(path: &Path) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "jpg" | "jpeg" | "png" | "webp" | "bmp" | "gif" | "tif" | "tiff"
            )
        })
}

fn is_cover_image_name(path: &Path) -> bool {
    let stem = path
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    matches!(
        stem.as_str(),
        "cover"
            | "folder"
            | "front"
            | "album"
            | "albumart"
            | "album_art"
            | "artwork"
            | "封面"
            | "专辑封面"
    )
}

/// Image files that make up an album's cover art and must be shared by both
/// sides of a split. Cover-like names anywhere in the album tree count; if
/// none exist, generic images directly in the album root are shared.
fn collect_album_cover_files(
    tracks: &[&Track],
    source_dir: &Path,
    album_dirs: &HashSet<PathBuf>,
) -> Vec<PathBuf> {
    let mut named = HashSet::new();
    let mut root_generic = Vec::new();
    let mut stack = vec![source_dir.to_path_buf()];
    while let Some(directory) = stack.pop() {
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                // A nested album directory (e.g. an alternate release stored
                // under the parent album) owns its own cover files. Copying
                // them into the parent group would collide with the nested
                // group's own target cover path.
                if path != source_dir && album_dirs.contains(&path) {
                    continue;
                }
                stack.push(path);
                continue;
            }
            if !meta.is_file() || !is_image_file(&path) {
                continue;
            }
            if is_cover_image_name(&path) {
                named.insert(path);
            } else if directory == source_dir {
                root_generic.push(path);
            }
        }
    }
    if named.is_empty() {
        named.extend(root_generic);
    }
    for track in tracks {
        if let Some(cover) = &track.cover_path {
            let cover_path = Path::new(cover);
            if cover_path.starts_with(source_dir) && cover_path.is_file() {
                named.insert(cover_path.to_path_buf());
            }
        }
    }
    let mut covers: Vec<PathBuf> = named.into_iter().collect();
    covers.sort();
    covers
}

fn token_mix(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x100000001b3);
    }
    *hash ^= 0xff;
    *hash = hash.wrapping_mul(0x100000001b3);
}

fn token_mix_option(hash: &mut u64, value: Option<&str>) {
    match value {
        Some(value) => token_mix(hash, value.as_bytes()),
        None => token_mix(hash, b"none"),
    }
}

fn token_mix_file(hash: &mut u64, file: &PlannedFile) {
    token_mix(hash, file.source.to_string_lossy().as_bytes());
    token_mix(hash, file.target.to_string_lossy().as_bytes());
    token_mix(hash, file.kind.as_bytes());
    token_mix(hash, &[u8::from(file.copy)]);
    let (size, mtime) = path_stamp(&file.source);
    token_mix(hash, &size.unwrap_or(u64::MAX).to_le_bytes());
    token_mix(hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
}

fn token_mix_track_move(hash: &mut u64, track_move: &TrackPathMove) {
    token_mix(hash, track_move.old_path.as_bytes());
    token_mix(hash, track_move.new_path.as_bytes());
    token_mix_option(hash, track_move.old_media.as_deref());
    token_mix_option(hash, track_move.new_media.as_deref());
    token_mix_option(hash, track_move.old_album.as_deref());
    token_mix_option(hash, track_move.new_album.as_deref());
    token_mix_option(hash, track_move.old_cover.as_deref());
    token_mix_option(hash, track_move.new_cover.as_deref());
    token_mix(hash, &[u8::from(track_move.reset_album_aggregates)]);
}

fn token_mix_tag_write(hash: &mut u64, tag: &PlannedTagWrite) {
    token_mix(hash, tag.path.as_bytes());
    token_mix(hash, tag.source_path.as_bytes());
    token_mix(hash, tag.format.as_bytes());
    token_mix_option(hash, tag.old_album.as_deref());
    token_mix(hash, tag.new_album.as_bytes());
    token_mix(hash, tag.before_hash.as_bytes());
    let (size, mtime) = path_stamp(Path::new(&tag.source_path));
    token_mix(hash, &size.unwrap_or(u64::MAX).to_le_bytes());
    token_mix(hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
}

/// Runs independent per-file work on a bounded worker pool and returns the
/// results in input order, like ripgrep's parallel walker. File metadata
/// probes and full-content hashes are CPU/IO independent, so keeping them off
/// a single sequential loop is what makes large-library plans responsive.
fn parallel_map<T, R>(items: &[T], work: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    parallel_map_with(items, 16, work)
}

fn parallel_map_with<T, R>(items: &[T], max_workers: usize, work: impl Fn(&T) -> R + Sync) -> Vec<R>
where
    T: Sync,
    R: Send,
{
    if items.len() <= 1 {
        return items.iter().map(work).collect();
    }
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(1, max_workers.max(1))
        .min(items.len());
    if workers <= 1 {
        return items.iter().map(work).collect();
    }
    let next = AtomicUsize::new(0);
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::scope(|scope| {
        for _ in 0..workers {
            let sender = sender.clone();
            let next = &next;
            let work = &work;
            scope.spawn(move || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(index) else {
                        break;
                    };
                    if sender.send((index, work(item))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        let mut results: Vec<Option<R>> = (0..items.len()).map(|_| None).collect();
        for (index, result) in receiver {
            results[index] = Some(result);
        }
        results
            .into_iter()
            .map(|result| result.expect("parallel worker missing result"))
            .collect()
    })
}

fn plan_token(
    mode: OrganizeMode,
    entries: &[OrganizePlanEntry],
    moves: &[PlannedMove],
    album_moves: &[PlannedAlbumMove],
    album_deletes: &[AlbumKeyDelete],
) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    token_mix(&mut hash, mode.as_str().as_bytes());
    for entry in entries {
        token_mix(&mut hash, entry.source.as_bytes());
        token_mix(&mut hash, entry.target.as_bytes());
        token_mix(
            &mut hash,
            match entry.action {
                OrganizeAction::Move => b"move",
                OrganizeAction::Skip => b"skip",
                OrganizeAction::Conflict => b"conflict",
            },
        );
        token_mix(&mut hash, entry.category.as_bytes());
        if let Some(class) = entry.class {
            token_mix(&mut hash, class.as_str().as_bytes());
        } else {
            token_mix(&mut hash, b"none");
        }
        token_mix(&mut hash, &(entry.tracks as u64).to_le_bytes());
        token_mix(&mut hash, &entry.bytes.to_le_bytes());
        if let Some(reason) = &entry.reason {
            token_mix(&mut hash, reason.as_bytes());
        }
        if let Some(code) = &entry.reason_code {
            token_mix(&mut hash, code.as_bytes());
        }
        for companion in &entry.companions {
            token_mix(&mut hash, companion.kind.as_bytes());
            token_mix(&mut hash, companion.source.as_bytes());
            token_mix(&mut hash, companion.target.as_bytes());
        }
    }
    for planned in moves {
        token_mix(&mut hash, planned.root.to_string_lossy().as_bytes());
        for file in &planned.files {
            token_mix_file(&mut hash, file);
        }
        for track_move in &planned.tracks {
            token_mix_track_move(&mut hash, track_move);
        }
        for tag in &planned.tags {
            token_mix_tag_write(&mut hash, tag);
        }
    }
    for planned in album_moves {
        token_mix(&mut hash, planned.root.to_string_lossy().as_bytes());
        token_mix(&mut hash, planned.source_dir.to_string_lossy().as_bytes());
        token_mix(&mut hash, planned.target_dir.to_string_lossy().as_bytes());
        token_mix(&mut hash, &planned.bytes.to_le_bytes());
        token_mix(&mut hash, &(planned.file_count as u64).to_le_bytes());
        let (size, mtime) = path_stamp(&planned.source_dir);
        token_mix(&mut hash, &size.unwrap_or(u64::MAX).to_le_bytes());
        token_mix(&mut hash, &mtime.unwrap_or(i64::MIN).to_le_bytes());
        for track_move in &planned.tracks {
            token_mix_track_move(&mut hash, track_move);
        }
        for tag in &planned.tags {
            token_mix_tag_write(&mut hash, tag);
        }
    }
    for delete in album_deletes {
        token_mix(&mut hash, delete.album_key.as_bytes());
        if let Some(row) = &delete.old_row {
            token_mix(&mut hash, row.fingerprint.as_bytes());
            token_mix(&mut hash, &row.vocal_count.to_le_bytes());
            token_mix(&mut hash, &row.instrumental_count.to_le_bytes());
            token_mix(&mut hash, &row.unknown_count.to_le_bytes());
        }
    }
    format!("{hash:016x}")
}

/// Build a complete dry-run plan from the current database and filesystem.
#[cfg(test)]
pub(crate) fn build_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
) -> Result<BuiltPlan> {
    build_plan_mode(
        db,
        roots,
        playback_status,
        current_track,
        OrganizeMode::File,
    )
}

/// Build either the legacy per-file plan or the album-directory plan.
pub(crate) fn build_plan_mode(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
    mode: OrganizeMode,
) -> Result<BuiltPlan> {
    match mode {
        OrganizeMode::File => build_file_plan(db, roots, playback_status, current_track),
        OrganizeMode::Album => build_album_plan(db, roots, playback_status, current_track),
    }
}

const PLAN_PREVIEW_LIMIT: usize = 64;
const PLAN_CONFLICT_PREVIEW_LIMIT: usize = 32;

/// Compacts an oversized plan for IPC/UI while preserving the apply token and
/// summary counts. Conflicts are retained first (up to a bound), then the
/// remaining preview slots are filled in original entry order.
pub(crate) fn compact_plan(mut plan: OrganizePlan) -> OrganizePlan {
    let total = plan.entries.len();
    plan.entries_total = total;
    if total <= PLAN_PREVIEW_LIMIT {
        plan.entries_truncated = false;
        return plan;
    }
    let entries = std::mem::take(&mut plan.entries);
    let mut keep = vec![false; entries.len()];
    let mut selected = 0usize;
    for (index, entry) in entries.iter().enumerate() {
        if entry.action == OrganizeAction::Conflict && selected < PLAN_CONFLICT_PREVIEW_LIMIT {
            keep[index] = true;
            selected += 1;
        }
    }
    for (index, _) in entries.iter().enumerate() {
        if selected >= PLAN_PREVIEW_LIMIT {
            break;
        }
        if !keep[index] {
            keep[index] = true;
            selected += 1;
        }
    }
    plan.entries = entries
        .into_iter()
        .enumerate()
        .filter_map(|(index, entry)| keep[index].then_some(entry))
        .collect();
    plan.entries_truncated = true;
    plan
}

fn build_file_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
) -> Result<BuiltPlan> {
    let snapshot = db.organizer_snapshot()?;
    let tracks = snapshot.tracks;
    let vocal_map: HashMap<&str, &VocalEntry> = snapshot
        .vocals
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();

    let existing_paths: HashSet<String> = tracks.iter().map(|track| track.path.clone()).collect();
    let mut groups: BTreeMap<String, Vec<Track>> = BTreeMap::new();
    for track in tracks {
        groups
            .entry(track.media().to_string())
            .or_default()
            .push(track);
    }

    let active = playback_status != PlaybackStatus::Stopped;
    let current_track_path = current_track.map(|track| track.path.clone());
    let current_media = current_track.map(|track| track.media().to_string());

    let mut entries = Vec::with_capacity(groups.len());
    let mut moves = Vec::new();
    let mut planned_targets: HashSet<String> = HashSet::new();

    for (source_text, group) in groups {
        let source_path = Path::new(&source_text).to_path_buf();
        let is_cue = group.len() > 1 || group.iter().any(|track| track.media_path.is_some());

        let mut classes: Vec<VocalClass> = Vec::with_capacity(group.len());
        for track in &group {
            match vocal_map.get(track.path.as_str()) {
                Some(entry) => classes.push(entry.class),
                None => classes.push(VocalClass::Unknown),
            }
        }
        let mut unique_classes: Vec<VocalClass> = Vec::new();
        for class in &classes {
            if !unique_classes.contains(class) {
                unique_classes.push(*class);
            }
        }
        let uniform_class = (unique_classes.len() == 1).then_some(unique_classes[0]);
        let category = class_category(uniform_class);
        // A mixed CUE has no single class; Unknown is the honest display.
        let class_value = Some(uniform_class.unwrap_or(VocalClass::Unknown));

        let mut entry = OrganizePlanEntry {
            source: source_text.clone(),
            target: source_text.clone(),
            action: OrganizeAction::Move,
            class: class_value,
            category: category.to_string(),
            tracks: group.len(),
            bytes: 0,
            companions: Vec::new(),
            reason: None,
            reason_code: None,
        };

        let skip_reason = if unique_classes.len() > 1 {
            let labels: Vec<&str> = unique_classes
                .iter()
                .map(|class| class_label(Some(*class)))
                .collect();
            Some(format!(
                "CUE 分轨分类不一致（{}），跳过整张媒体",
                labels.join(" / ")
            ))
        } else if active
            && (current_media.as_deref() == Some(source_text.as_str())
                || current_track_path.as_deref() == Some(source_text.as_str()))
        {
            Some("正在播放当前文件，请先停止播放".to_string())
        } else {
            None
        };

        let Some(root) = containing_root(&source_path, roots) else {
            entry.action = OrganizeAction::Skip;
            entry.reason = Some(skip_reason.unwrap_or_else(|| "不在扫描目录内".into()));
            entries.push(entry);
            continue;
        };
        let root = root.clone();
        let Ok(relative) = source_path.strip_prefix(&root) else {
            entry.action = OrganizeAction::Skip;
            entry.reason = Some(skip_reason.unwrap_or_else(|| "无法计算相对路径".into()));
            entries.push(entry);
            continue;
        };
        let target_path = root.join(category).join(strip_category_prefix(relative));
        let target_text = target_path.to_string_lossy().into_owned();
        entry.target = target_text.clone();

        if let Some(reason) = skip_reason {
            entry.action = OrganizeAction::Skip;
            entry.reason = Some(reason);
            entries.push(entry);
            continue;
        }

        if source_path == target_path {
            entry.action = OrganizeAction::Skip;
            entry.reason = Some("已在分类目录".into());
            entries.push(entry);
            continue;
        }

        if !source_path.is_file() {
            entry.action = OrganizeAction::Skip;
            entry.reason = Some("源文件不存在".into());
            entries.push(entry);
            continue;
        }

        // Build the track path rewrites first; an unexpected virtual path is a
        // conflict rather than a silent partial rename.
        let mut track_moves = Vec::with_capacity(group.len());
        let mut track_error = None;
        for track in &group {
            let new_path = if track.path == source_text {
                target_text.clone()
            } else if let Some(suffix) = track.path.strip_prefix(&source_text)
                && suffix.starts_with("#cue")
            {
                format!("{target_text}{suffix}")
            } else {
                track_error = Some(format!("无法映射曲目路径：{}", track.path));
                break;
            };
            if existing_paths.contains(&new_path) && new_path != track.path {
                track_error = Some(format!("数据库已存在目标路径：{new_path}"));
                break;
            }
            let media = track
                .media_path
                .as_ref()
                .map(|_| (source_text.clone(), target_text.clone()));
            track_moves.push(TrackPathMove {
                old_path: track.path.clone(),
                new_path,
                old_media: media.as_ref().map(|pair| pair.0.clone()),
                new_media: media.as_ref().map(|pair| pair.1.clone()),
                old_album: None,
                new_album: None,
                old_cover: None,
                new_cover: None,
                reset_album_aggregates: false,
            });
        }
        if let Some(reason) = track_error {
            entry.action = OrganizeAction::Conflict;
            entry.reason = Some(reason);
            entries.push(entry);
            continue;
        }

        let mut companions = Vec::new();
        let mut conflict: Option<String> = None;

        // Matching `.lrc` sidecar travels with the audio file so local lyrics
        // keep resolving through `<audio>.with_extension("lrc")`.
        let lrc_source = source_path.with_extension("lrc");
        let lrc_target = target_path.with_extension("lrc");
        if lrc_source.is_file() {
            companions.push(("lrc".to_string(), lrc_source.clone(), lrc_target.clone()));
        }

        if is_cue {
            let sheets = find_cue_sheets(&source_path);
            if sheets.len() != 1 {
                entry.action = OrganizeAction::Skip;
                entry.reason = Some(if sheets.is_empty() {
                    "未找到匹配的 CUE 工作表，跳过整张媒体".into()
                } else {
                    "多个 CUE 工作表指向同一媒体，跳过整张媒体".into()
                });
                entries.push(entry);
                continue;
            }
            let cue_sheet = &sheets[0];
            let parsed = cue::load(cue_sheet).ok().flatten();
            let simple_name = parsed
                .as_ref()
                .and_then(|sheet| sheet.spans())
                .is_some_and(|file| {
                    !file.name.contains('/')
                        && !file.name.contains('\\')
                        && Path::new(&file.name).components().count() == 1
                });
            if !simple_name || cue_sheet.parent() != source_path.parent() {
                entry.action = OrganizeAction::Skip;
                entry.reason = Some("CUE 引用路径包含子目录，暂不自动移动".into());
                entries.push(entry);
                continue;
            }
            let Some(file_name) = cue_sheet.file_name() else {
                entry.action = OrganizeAction::Conflict;
                entry.reason = Some("CUE 工作表文件名无效".into());
                entries.push(entry);
                continue;
            };
            companions.push((
                "cue".to_string(),
                cue_sheet.clone(),
                target_path.with_file_name(file_name),
            ));
        }

        // Target conflicts and destination validity.
        if !path_within_os_limit(&target_path) {
            conflict = Some(format!("目标路径超过系统长度上限：{target_text}"));
        } else if path_exists(&target_path) {
            conflict = Some(format!("目标已存在：{target_text}"));
        } else if let Some(parent) = target_path.parent()
            && let Some(ancestor) = nearest_existing_ancestor(parent)
            && !ancestor.is_dir()
        {
            conflict = Some(format!("目标路径不是目录：{}", ancestor.display()));
        }
        for (kind, _companion_source, companion_target) in &companions {
            if conflict.is_some() {
                break;
            }
            if !path_within_os_limit(companion_target) {
                conflict = Some(format!(
                    "目标附属{}路径超过系统长度上限：{}",
                    if kind == "cue" { "CUE " } else { "歌词" },
                    companion_target.display()
                ));
            } else if path_exists(companion_target) {
                conflict = Some(format!(
                    "目标附属{}已存在：{}",
                    if kind == "cue" { "CUE " } else { "歌词" },
                    companion_target.display()
                ));
            } else if let Some(parent) = companion_target.parent()
                && let Some(ancestor) = nearest_existing_ancestor(parent)
                && !ancestor.is_dir()
            {
                conflict = Some(format!("目标路径不是目录：{}", ancestor.display()));
            }
        }
        if conflict.is_none() {
            let mut targets = Vec::with_capacity(1 + companions.len());
            targets.push(target_text.clone());
            targets.extend(
                companions
                    .iter()
                    .map(|(_, _, target)| target.to_string_lossy().into_owned()),
            );
            for target in targets {
                if !planned_targets.insert(target.clone()) {
                    conflict = Some(format!("目标路径与其他计划项冲突：{target}"));
                    break;
                }
            }
        }

        let mut bytes = file_size(&source_path);
        for (_, companion_source, _) in &companions {
            bytes = bytes.saturating_add(file_size(companion_source));
        }
        entry.bytes = bytes;
        entry.companions = companions
            .iter()
            .map(|(kind, source, target)| OrganizePlanFile {
                source: source.to_string_lossy().into_owned(),
                target: target.to_string_lossy().into_owned(),
                kind: kind.clone(),
            })
            .collect();

        if let Some(reason) = conflict {
            entry.action = OrganizeAction::Conflict;
            entry.reason = Some(reason);
            entries.push(entry);
            continue;
        }

        let mut files = Vec::with_capacity(1 + companions.len());
        files.push(PlannedFile {
            source: source_path,
            target: target_path,
            kind: "audio",
            copy: false,
        });
        for (kind, source, target) in companions {
            files.push(PlannedFile {
                source,
                target,
                kind: if kind == "cue" { "cue" } else { "lrc" },
                copy: false,
            });
        }
        moves.push(PlannedMove {
            root,
            files,
            tracks: track_moves,
            tags: Vec::new(),
        });
        entries.push(entry);
    }

    // Per-root free-space check. Renames within one filesystem do not need
    // extra space, but a nested mount or copy fallback does; the check keeps a
    // confirmed plan from starting a move that cannot finish.
    let mut required_by_root: BTreeMap<PathBuf, u64> = BTreeMap::new();
    for planned in &moves {
        let bytes = planned
            .files
            .iter()
            .map(|file| file_size(&file.source))
            .fold(0u64, u64::saturating_add);
        *required_by_root.entry(planned.root.clone()).or_default() += bytes;
    }
    let mut space_error = None;
    let mut available_bytes: Option<u64> = None;
    let mut all_known = !required_by_root.is_empty();
    for (root, required) in &required_by_root {
        let available = available_space(root);
        match available {
            Some(free) => {
                available_bytes = Some(available_bytes.map_or(free, |current| current.min(free)));
                if *required > free && space_error.is_none() {
                    space_error = Some(format!(
                        "目标空间不足：{} 需要 {} 字节，当前可用 {} 字节",
                        root.display(),
                        required,
                        free
                    ));
                }
            }
            None => all_known = false,
        }
    }
    if !all_known && available_bytes.is_none() {
        available_bytes = None;
    }

    let mut summary = OrganizeSummary::default();
    for entry in &entries {
        match entry.action {
            OrganizeAction::Move => {
                summary.movable += 1;
                summary.files += 1 + entry.companions.len();
                summary.tracks += entry.tracks;
                summary.bytes = summary.bytes.saturating_add(entry.bytes);
            }
            OrganizeAction::Skip => summary.skipped += 1,
            OrganizeAction::Conflict => summary.conflicts += 1,
        }
    }
    let space_ok = space_error.is_none();
    let token = plan_token(OrganizeMode::File, &entries, &moves, &[], &[]);
    let entries_total = entries.len();
    let public = OrganizePlan {
        mode: OrganizeMode::File,
        token,
        entries,
        entries_total,
        entries_truncated: false,
        summary,
        required_bytes: moves
            .iter()
            .flat_map(|planned| planned.files.iter())
            .map(|file| file_size(&file.source))
            .fold(0u64, u64::saturating_add),
        available_bytes,
        space_ok,
        space_error,
    };

    Ok(BuiltPlan {
        mode: OrganizeMode::File,
        public,
        moves,
        album_moves: Vec::new(),
        album_deletes: Vec::new(),
        cleanup_dirs: Vec::new(),
        rollback_cleanup_dirs: Vec::new(),
    })
}

fn cue_album_valid(members: &[&Track]) -> std::result::Result<(), String> {
    let mut seen = HashSet::new();
    let media_counts: HashMap<&str, usize> =
        members.iter().fold(HashMap::new(), |mut map, track| {
            *map.entry(track.media()).or_insert(0) += 1;
            map
        });
    for track in members {
        let media = track.media();
        let is_cue =
            track.media_path.is_some() || media_counts.get(media).copied().unwrap_or(0) > 1;
        if !is_cue || !seen.insert(media.to_string()) {
            continue;
        }
        let media_path = Path::new(media);
        let sheets = find_cue_sheets(media_path);
        if sheets.len() != 1 {
            return Err(if sheets.is_empty() {
                "未找到匹配的 CUE 工作表，跳过整张媒体".into()
            } else {
                "多个 CUE 工作表指向同一媒体，跳过整张媒体".into()
            });
        }
        let cue_sheet = &sheets[0];
        let parsed = cue::load(cue_sheet).ok().flatten();
        let simple_name = parsed
            .as_ref()
            .and_then(|sheet| sheet.spans())
            .is_some_and(|file| {
                !file.name.contains('/')
                    && !file.name.contains('\\')
                    && Path::new(&file.name).components().count() == 1
            });
        if !simple_name || cue_sheet.parent() != media_path.parent() {
            return Err("CUE 引用路径包含子目录，暂不自动移动".into());
        }
    }
    Ok(())
}

fn build_album_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
) -> Result<BuiltPlan> {
    // The normal album plan also merges newly classified leftovers into an
    // existing category album directory (files that already exist still
    // conflict), so earlier manual verdicts are movable from the tools card.
    build_album_plan_filtered(db, roots, playback_status, current_track, None, true)
}

/// Builds the album move plan for the album containing `path` after a manual
/// verdict. Target album directories that already exist may receive the
/// newly classified side as a merge, while existing files are still conflicts.
pub(crate) fn build_album_plan_for_path(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
    path: &str,
) -> Result<BuiltPlan> {
    build_album_plan_filtered(db, roots, playback_status, current_track, Some(path), true)
}

fn build_album_plan_filtered(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
    scope_path: Option<&str>,
    merge_existing: bool,
) -> Result<BuiltPlan> {
    let snapshot = db.organizer_snapshot()?;
    let tracks = snapshot.tracks;
    let vocal_map: HashMap<&str, &VocalEntry> = snapshot
        .vocals
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let album_rows = snapshot.album_rows;
    let existing_paths: HashSet<String> = tracks.iter().map(|track| track.path.clone()).collect();
    let groups = album::album_groups(&tracks);
    let directory_index = (scope_path.is_none()).then(|| DirectoryIndex::build(roots));

    let active = playback_status != PlaybackStatus::Stopped;
    let latest_tracks: HashMap<&str, &Track> = tracks
        .iter()
        .map(|track| (track.path.as_str(), track))
        .collect();
    let current_album_dir = current_track.map(|track| {
        let path = latest_tracks
            .get(track.path.as_str())
            .copied()
            .unwrap_or(track);
        album::album_dir_for_media(Path::new(path.media()))
    });

    struct SplitSidePlan<'a> {
        class: VocalClass,
        category: &'static str,
        tracks: Vec<&'a Track>,
        target_dir: PathBuf,
        target_text: String,
        files: Vec<PlannedFile>,
        track_moves: Vec<TrackPathMove>,
        tags: Vec<PlannedTagWrite>,
        companions: Vec<OrganizePlanFile>,
        bytes: u64,
    }

    let mut entries = Vec::with_capacity(groups.len());
    let mut file_moves: Vec<PlannedMove> = Vec::new();
    let mut album_moves: Vec<PlannedAlbumMove> = Vec::new();
    let mut album_deletes: Vec<AlbumKeyDelete> = Vec::new();
    let mut cleanup_dirs: Vec<String> = Vec::new();
    let mut rollback_cleanup_dirs: Vec<String> = Vec::new();
    let mut planned_targets: HashSet<String> = HashSet::new();
    let album_dirs: HashSet<PathBuf> = groups.iter().map(|group| group.dir.clone()).collect();

    // Instrumental album/side moves need real tag probes, and tag rewrites
    // need a full-content CAS hash. Compute those once, in parallel, before
    // the deterministic planning loop walks the groups; the loop then only
    // merges the cached results (no repeated file reads).
    let mut tag_tasks: Vec<((PathBuf, String), PathBuf, PathBuf, String)> = Vec::new();
    let mut seen_tag_tasks: HashSet<(PathBuf, String)> = HashSet::new();
    for group in &groups {
        if let Some(path) = scope_path
            && !group
                .tracks
                .iter()
                .any(|track| track.path == path || track.media() == path)
        {
            continue;
        }
        let Some(root) = containing_root(&group.dir, roots) else {
            continue;
        };
        let Ok(relative) = group.dir.strip_prefix(root) else {
            continue;
        };
        let base_relative = strip_category_prefix(relative);
        let target_dir = root
            .join(CATEGORY_INSTRUMENTAL)
            .join(instrumental_relative(&base_relative));
        for track in &group.tracks {
            let Some(entry) = vocal_map.get(track.path.as_str()) else {
                continue;
            };
            if entry.class != VocalClass::Instrumental {
                continue;
            }
            let media_old_path = PathBuf::from(track.media());
            let Ok(relative_media) = media_old_path.strip_prefix(&group.dir) else {
                continue;
            };
            let desired = instrumental_album_title(&track.album, &group.dir);
            let key = (media_old_path.clone(), desired.clone());
            if !seen_tag_tasks.insert(key.clone()) {
                continue;
            }
            let new_media_path = target_dir.join(relative_media);
            tag_tasks.push((key, media_old_path, new_media_path, desired));
        }
    }
    let cached_probes = if tag_tasks.is_empty() {
        HashMap::new()
    } else {
        db.organize_probe_cache().unwrap_or_default()
    };
    let mut probe_map: HashMap<PathBuf, TagProbeInfo> = HashMap::new();
    let mut probe_misses: Vec<PathBuf> = Vec::new();
    let mut seen_probe_paths: HashSet<PathBuf> = HashSet::new();
    for (_, source, _, _) in &tag_tasks {
        if !seen_probe_paths.insert(source.clone()) {
            continue;
        }
        let stat = fs::metadata(source)
            .ok()
            .map(|meta| (meta.len(), file_mtime_ns(&meta)));
        let cache_hit = stat.and_then(|(size, mtime_ns)| {
            cached_probes
                .get(source.to_string_lossy().as_ref())
                .filter(|row| row.size == size && row.mtime_ns == mtime_ns)
                .map(|row| TagProbeInfo {
                    format: row.format.clone(),
                    readable: row.readable,
                    album: row.album.clone(),
                    error: None,
                })
        });
        if let Some(info) = cache_hit {
            probe_map.insert(source.clone(), info);
        } else {
            probe_misses.push(source.clone());
        }
    }
    let fresh_probes: Vec<(PathBuf, TagProbeInfo, Option<OrganizeProbeRow>)> = parallel_map(
        &probe_misses,
        |path| match crate::metadata::probe::probe_file(path) {
            Ok(proof) => {
                let (size, mtime_ns) = fs::metadata(path)
                    .ok()
                    .map(|meta| (meta.len(), file_mtime_ns(&meta)))
                    .unwrap_or((proof.size, 0));
                let info = TagProbeInfo {
                    format: proof.format.clone(),
                    readable: proof.readable,
                    album: proof.tags.album.clone(),
                    error: None,
                };
                let row = OrganizeProbeRow {
                    path: path.to_string_lossy().into_owned(),
                    size,
                    mtime_ns,
                    format: proof.format,
                    readable: proof.readable,
                    album: info.album.clone(),
                };
                (path.clone(), info, Some(row))
            }
            Err(error) => (
                path.clone(),
                TagProbeInfo {
                    format: String::new(),
                    readable: false,
                    album: None,
                    error: Some(format!(
                        "读取音频标签失败，无法写入专辑标签（{}）：{error}",
                        path.display()
                    )),
                },
                None,
            ),
        },
    );
    let mut cache_rows: Vec<OrganizeProbeRow> = Vec::with_capacity(fresh_probes.len());
    for (path, info, row) in fresh_probes {
        if let Some(row) = row {
            cache_rows.push(row);
        }
        probe_map.insert(path, info);
    }
    if !cache_rows.is_empty() {
        let _ = db.store_organize_probe_cache(&cache_rows);
    }
    let tag_plan = |source: &Path, target: &Path, desired: &str| {
        if let Some(probe) = probe_map.get(source) {
            plan_album_tag_write_from_probe(source, target, desired, probe)
        } else {
            plan_album_tag_write(source, target, desired)
        }
    };

    let mut scope_found = scope_path.is_none();
    for group in &groups {
        if let Some(path) = scope_path {
            let matches = group
                .tracks
                .iter()
                .any(|track| track.path == path || track.media() == path);
            if !matches {
                continue;
            }
            scope_found = true;
        }
        let is_cue = album::group_is_cue(group);
        let aggregate = album::aggregate_model(&group.tracks, &vocal_map, false);
        let all_cue_manual = !is_cue
            || group.tracks.iter().all(|track| {
                vocal_map
                    .get(track.path.as_str())
                    .is_some_and(|entry| entry.source == VocalSource::Manual)
            });
        let album_class = aggregate.class;
        let source_dir = group.dir.clone();
        let source_text = group.key.clone();
        let (bytes, file_count) = directory_index
            .as_ref()
            .and_then(|index| index.stats(&source_dir))
            .unwrap_or_else(|| {
                if source_dir.is_dir() {
                    directory_stats(&source_dir)
                } else {
                    (0, 0)
                }
            });

        let mut vocal_tracks: Vec<&Track> = Vec::new();
        let mut instrumental_tracks: Vec<&Track> = Vec::new();
        let mut unknown_tracks: Vec<&Track> = Vec::new();
        for track in &group.tracks {
            match vocal_map.get(track.path.as_str()) {
                Some(entry) => match entry.class {
                    VocalClass::Vocal => vocal_tracks.push(*track),
                    VocalClass::Instrumental => instrumental_tracks.push(*track),
                    VocalClass::Unknown => unknown_tracks.push(*track),
                },
                None => unknown_tracks.push(*track),
            }
        }

        let mut skip_entry = |target: String, category: String, code: &str, reason: &str| {
            entries.push(OrganizePlanEntry {
                source: source_text.clone(),
                target,
                action: OrganizeAction::Skip,
                class: Some(album_class),
                category,
                tracks: group.tracks.len(),
                bytes,
                companions: Vec::new(),
                reason: Some(reason.to_string()),
                reason_code: Some(code.to_string()),
            });
        };

        let Some(root) = containing_root(&source_dir, roots).cloned() else {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "out_of_root",
                "不在扫描目录内",
            );
            continue;
        };
        let Ok(relative) = source_dir.strip_prefix(&root) else {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "relative_path",
                "无法计算相对路径",
            );
            continue;
        };
        let base_relative = strip_category_prefix(relative);
        if base_relative.as_os_str().is_empty() {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "album_root_is_scan_root",
                "位于扫描目录或分类根目录，无法整张专辑移动",
            );
            continue;
        }
        let playing_album = active
            && current_album_dir
                .as_ref()
                .is_some_and(|dir| dir.starts_with(&source_dir));

        if !source_dir.is_dir() {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "album_dir_missing",
                "专辑目录不存在",
            );
            continue;
        }
        if playing_album {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "playing",
                "正在播放当前专辑，请先停止播放",
            );
            continue;
        }
        if is_cue {
            if !all_cue_manual {
                skip_entry(
                    source_text.clone(),
                    class_category(Some(album_class)).to_string(),
                    "cue_needs_manual",
                    "CUE 专辑需逐曲人工判定后才能移动",
                );
                continue;
            }
            if !unknown_tracks.is_empty() {
                skip_entry(
                    source_text.clone(),
                    class_category(Some(album_class)).to_string(),
                    "unknown",
                    "CUE 专辑仍有未判定曲目，保持原地",
                );
                continue;
            }
            if !vocal_tracks.is_empty() && !instrumental_tracks.is_empty() {
                skip_entry(
                    source_text.clone(),
                    class_category(Some(album_class)).to_string(),
                    "mixed",
                    "CUE 媒体无法按歌曲拆分，保持原地",
                );
                continue;
            }
            if let Err(reason) = cue_album_valid(&group.tracks) {
                skip_entry(
                    source_text.clone(),
                    class_category(Some(album_class)).to_string(),
                    "cue_complex",
                    &reason,
                );
                continue;
            }
        }
        if !is_cue && vocal_tracks.is_empty() && instrumental_tracks.is_empty() {
            skip_entry(
                source_text.clone(),
                CATEGORY_UNKNOWN.to_string(),
                "unknown",
                "专辑曲目未判定，保持原地",
            );
            continue;
        }

        let uniform_vocal =
            !vocal_tracks.is_empty() && instrumental_tracks.is_empty() && unknown_tracks.is_empty();
        let uniform_instrumental =
            vocal_tracks.is_empty() && !instrumental_tracks.is_empty() && unknown_tracks.is_empty();

        let uniform_target_dir = if uniform_vocal {
            Some(
                root.join(CATEGORY_VOCAL)
                    .join(vocal_relative(&base_relative)),
            )
        } else if uniform_instrumental {
            Some(
                root.join(CATEGORY_INSTRUMENTAL)
                    .join(instrumental_relative(&base_relative)),
            )
        } else {
            None
        };
        let merge_uniform_target = merge_existing
            && uniform_target_dir
                .as_ref()
                .is_some_and(|target| *target != source_dir && path_exists(target));
        if (uniform_vocal || uniform_instrumental) && !merge_uniform_target {
            let category = if uniform_instrumental {
                CATEGORY_INSTRUMENTAL
            } else {
                CATEGORY_VOCAL
            };
            let target_dir = uniform_target_dir.expect("uniform target");
            let target_text = target_dir.to_string_lossy().into_owned();

            let mut track_moves = Vec::with_capacity(group.tracks.len());
            let mut planned_tags: Vec<PlannedTagWrite> = Vec::new();
            let mut tag_targets: HashMap<PathBuf, String> = HashMap::new();
            let mut track_error = None;
            for track in &group.tracks {
                let media_old = track.media().to_string();
                let media_old_path = Path::new(&media_old);
                let new_media_path = if target_dir == source_dir {
                    media_old_path.to_path_buf()
                } else {
                    let Ok(relative_media) = media_old_path.strip_prefix(&source_dir) else {
                        track_error = Some(format!("无法映射媒体路径：{media_old}"));
                        break;
                    };
                    target_dir.join(relative_media)
                };
                if !path_within_os_limit(&new_media_path) {
                    track_error = Some(format!(
                        "目标路径超过系统长度上限：{}",
                        new_media_path.display()
                    ));
                    break;
                }
                let new_media = new_media_path.to_string_lossy().into_owned();
                if uniform_instrumental {
                    let desired = instrumental_album_title(&track.album, &source_dir);
                    if let Some(existing) = tag_targets.get(media_old_path) {
                        if existing != &desired {
                            track_error = Some(format!(
                                "同一媒体的专辑标签目标冲突：{}（{existing} / {desired}）",
                                media_old
                            ));
                            break;
                        }
                    } else {
                        match tag_plan(media_old_path, &new_media_path, &desired) {
                            Ok(Some(tag)) => planned_tags.push(tag),
                            Ok(None) => {}
                            // Old version only renamed the folder/DB. A file
                            // already in the target directory cannot be moved
                            // to repair its tag, so unsupported containers stay
                            // in place without blocking the rest of the plan.
                            Err(TagPlanError::Unsupported(_)) if target_dir == source_dir => {}
                            Err(error) => {
                                track_error = Some(error.to_string());
                                break;
                            }
                        }
                        tag_targets.insert(media_old_path.to_path_buf(), desired);
                    }
                }
                let new_path = if track.path == media_old {
                    new_media.clone()
                } else if let Some(suffix) = track.path.strip_prefix(&media_old)
                    && suffix.starts_with("#cue")
                {
                    format!("{new_media}{suffix}")
                } else {
                    track_error = Some(format!("无法映射曲目路径：{}", track.path));
                    break;
                };
                if new_path != track.path && existing_paths.contains(&new_path) {
                    track_error = Some(format!("数据库已存在目标路径：{new_path}"));
                    break;
                }
                if track.media_path.is_some()
                    && new_media != media_old
                    && existing_paths.contains(&new_media)
                {
                    track_error = Some(format!("数据库已存在目标媒体路径：{new_media}"));
                    break;
                }
                let media_pair = track
                    .media_path
                    .as_ref()
                    .filter(|_| new_media != media_old)
                    .map(|_| (media_old.clone(), new_media.clone()));
                let (old_album, new_album) = if uniform_instrumental {
                    let new_title = instrumental_album_title(&track.album, &source_dir);
                    if new_title != track.album {
                        (Some(track.album.clone()), Some(new_title))
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
                let (old_cover, new_cover) = if target_dir != source_dir
                    && let Some(cover) = &track.cover_path
                    && let Ok(relative_cover) = Path::new(cover).strip_prefix(&source_dir)
                {
                    (
                        Some(cover.clone()),
                        Some(
                            target_dir
                                .join(relative_cover)
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    )
                } else {
                    (None, None)
                };
                if new_path != track.path || old_album.is_some() || old_cover.is_some() {
                    track_moves.push(TrackPathMove {
                        old_path: track.path.clone(),
                        new_path,
                        old_media: media_pair.as_ref().map(|pair| pair.0.clone()),
                        new_media: media_pair.map(|pair| pair.1),
                        old_album,
                        new_album,
                        old_cover,
                        new_cover,
                        reset_album_aggregates: false,
                    });
                }
            }
            if let Some(reason) = track_error {
                entries.push(OrganizePlanEntry {
                    source: source_text.clone(),
                    target: target_text.clone(),
                    action: OrganizeAction::Conflict,
                    class: Some(album_class),
                    category: category.to_string(),
                    tracks: group.tracks.len(),
                    bytes,
                    companions: Vec::new(),
                    reason: Some(reason),
                    reason_code: None,
                });
                continue;
            }

            if target_dir == source_dir {
                if track_moves.is_empty() && planned_tags.is_empty() {
                    skip_entry(
                        target_text,
                        category.to_string(),
                        "already_organized",
                        "已在分类目录",
                    );
                    continue;
                }
                entries.push(OrganizePlanEntry {
                    source: source_text.clone(),
                    target: target_text,
                    action: OrganizeAction::Move,
                    class: Some(album_class),
                    category: category.to_string(),
                    tracks: group.tracks.len(),
                    bytes: 0,
                    companions: Vec::new(),
                    reason: None,
                    reason_code: None,
                });
                file_moves.push(PlannedMove {
                    root: root.clone(),
                    files: Vec::new(),
                    tracks: track_moves,
                    tags: planned_tags,
                });
                continue;
            }

            let mut conflict: Option<String> = None;
            if !path_within_os_limit(&target_dir) {
                conflict = Some(format!("目标路径超过系统长度上限：{target_text}"));
            } else if path_exists(&target_dir) {
                conflict = Some(format!("目标专辑目录已存在：{target_text}"));
            } else if let Some(parent) = target_dir.parent()
                && let Some(ancestor) = nearest_existing_ancestor(parent)
                && !ancestor.is_dir()
            {
                conflict = Some(format!("目标路径不是目录：{}", ancestor.display()));
            }
            if conflict.is_none() && !planned_targets.insert(target_text.clone()) {
                conflict = Some(format!("目标专辑目录与其他计划项冲突：{target_text}"));
            }
            if let Some(reason) = conflict {
                entries.push(OrganizePlanEntry {
                    source: source_text.clone(),
                    target: target_text,
                    action: OrganizeAction::Conflict,
                    class: Some(album_class),
                    category: category.to_string(),
                    tracks: group.tracks.len(),
                    bytes,
                    companions: Vec::new(),
                    reason: Some(reason),
                    reason_code: None,
                });
                continue;
            }

            let old_row = album_rows.get(&group.key).cloned();
            let applied_row = match &old_row {
                Some(row) => {
                    let mut row = row.clone();
                    row.album_key = target_text.clone();
                    row
                }
                None => StoredAlbumVocal {
                    album_key: target_text.clone(),
                    class: album_class,
                    score: aggregate.score,
                    source: VocalSource::Model,
                    vocal_count: aggregate.vocal_count as u32,
                    instrumental_count: aggregate.instrumental_count as u32,
                    unknown_count: aggregate.unknown_count as u32,
                    needs_review: false,
                    reviewed: false,
                    model_id: None,
                    stale: false,
                    fingerprint: album::group_fingerprint(group),
                },
            };
            album_moves.push(PlannedAlbumMove {
                root,
                source_dir,
                target_dir,
                bytes,
                file_count,
                tracks: track_moves,
                tags: planned_tags,
                album: AlbumKeyMove {
                    old_key: group.key.clone(),
                    new_key: target_text.clone(),
                    old_row,
                    applied_row,
                },
            });
            entries.push(OrganizePlanEntry {
                source: source_text,
                target: target_text,
                action: OrganizeAction::Move,
                class: Some(album_class),
                category: category.to_string(),
                tracks: group.tracks.len(),
                bytes,
                companions: Vec::new(),
                reason: None,
                reason_code: None,
            });
            continue;
        }

        // Mixed or partially-classified album: split known songs into the
        // original-name vocal album and the `(Instrumental)` album; unknown
        // songs stay in the source directory.
        let mut sides: Vec<SplitSidePlan<'_>> = Vec::new();
        if !vocal_tracks.is_empty() {
            let target_dir = root
                .join(CATEGORY_VOCAL)
                .join(vocal_relative(&base_relative));
            sides.push(SplitSidePlan {
                class: VocalClass::Vocal,
                category: CATEGORY_VOCAL,
                tracks: vocal_tracks.clone(),
                target_text: target_dir.to_string_lossy().into_owned(),
                target_dir,
                files: Vec::new(),
                track_moves: Vec::new(),
                tags: Vec::new(),
                companions: Vec::new(),
                bytes: 0,
            });
        }
        if !instrumental_tracks.is_empty() {
            let target_dir = root
                .join(CATEGORY_INSTRUMENTAL)
                .join(instrumental_relative(&base_relative));
            sides.push(SplitSidePlan {
                class: VocalClass::Instrumental,
                category: CATEGORY_INSTRUMENTAL,
                tracks: instrumental_tracks.clone(),
                target_text: target_dir.to_string_lossy().into_owned(),
                target_dir,
                files: Vec::new(),
                track_moves: Vec::new(),
                tags: Vec::new(),
                companions: Vec::new(),
                bytes: 0,
            });
        }

        let mut side_error: Option<String> = None;
        for side in &mut sides {
            let target_changed = side.target_dir != source_dir;
            let mut tag_targets: HashMap<PathBuf, String> = HashMap::new();
            for track in &side.tracks {
                let media_old = track.media().to_string();
                let media_old_path = Path::new(&media_old);
                let new_media_path = if target_changed {
                    let Ok(relative_media) = media_old_path.strip_prefix(&source_dir) else {
                        side_error = Some(format!("无法映射媒体路径：{media_old}"));
                        break;
                    };
                    side.target_dir.join(relative_media)
                } else {
                    media_old_path.to_path_buf()
                };
                if !path_within_os_limit(&new_media_path) {
                    side_error = Some(format!(
                        "目标路径超过系统长度上限：{}",
                        new_media_path.display()
                    ));
                    break;
                }
                let new_media = new_media_path.to_string_lossy().into_owned();
                if side.class == VocalClass::Instrumental {
                    let desired = instrumental_album_title(&track.album, &source_dir);
                    if let Some(existing) = tag_targets.get(media_old_path) {
                        if existing != &desired {
                            side_error = Some(format!(
                                "同一媒体的专辑标签目标冲突：{media_old}（{existing} / {desired}）"
                            ));
                            break;
                        }
                    } else {
                        match tag_plan(media_old_path, &new_media_path, &desired) {
                            Ok(Some(tag)) => side.tags.push(tag),
                            Ok(None) => {}
                            Err(TagPlanError::Unsupported(_)) if !target_changed => {}
                            Err(error) => {
                                side_error = Some(error.to_string());
                                break;
                            }
                        }
                        tag_targets.insert(media_old_path.to_path_buf(), desired);
                    }
                }
                let new_path = if track.path == media_old {
                    new_media.clone()
                } else if let Some(suffix) = track.path.strip_prefix(&media_old)
                    && suffix.starts_with("#cue")
                {
                    format!("{new_media}{suffix}")
                } else {
                    side_error = Some(format!("无法映射曲目路径：{}", track.path));
                    break;
                };
                if new_path != track.path && existing_paths.contains(&new_path) {
                    side_error = Some(format!("数据库已存在目标路径：{new_path}"));
                    break;
                }
                if track.media_path.is_some()
                    && new_media != media_old
                    && existing_paths.contains(&new_media)
                {
                    side_error = Some(format!("数据库已存在目标媒体路径：{new_media}"));
                    break;
                }
                let (old_album, new_album) = if side.class == VocalClass::Instrumental {
                    let new_title = instrumental_album_title(&track.album, &source_dir);
                    if new_title != track.album {
                        (Some(track.album.clone()), Some(new_title))
                    } else {
                        (None, None)
                    }
                } else {
                    (None, None)
                };
                let (old_cover, new_cover) = if target_changed
                    && let Some(cover) = &track.cover_path
                    && let Ok(relative_cover) = Path::new(cover).strip_prefix(&source_dir)
                {
                    (
                        Some(cover.clone()),
                        Some(
                            side.target_dir
                                .join(relative_cover)
                                .to_string_lossy()
                                .into_owned(),
                        ),
                    )
                } else {
                    (None, None)
                };
                let path_changed = new_path != track.path;
                if target_changed || old_album.is_some() || path_changed {
                    let media_pair = track
                        .media_path
                        .as_ref()
                        .filter(|_| new_media != media_old)
                        .map(|_| (media_old.clone(), new_media.clone()));
                    side.track_moves.push(TrackPathMove {
                        old_path: track.path.clone(),
                        new_path,
                        old_media: media_pair.as_ref().map(|pair| pair.0.clone()),
                        new_media: media_pair.map(|pair| pair.1),
                        old_album,
                        new_album,
                        old_cover,
                        new_cover,
                        reset_album_aggregates: true,
                    });
                } else {
                    side.track_moves.push(TrackPathMove {
                        old_path: track.path.clone(),
                        new_path: track.path.clone(),
                        old_media: None,
                        new_media: None,
                        old_album: None,
                        new_album: None,
                        old_cover: None,
                        new_cover: None,
                        reset_album_aggregates: true,
                    });
                }
                if target_changed {
                    let size = file_size(media_old_path);
                    side.bytes = side.bytes.saturating_add(size);
                    side.files.push(PlannedFile {
                        source: media_old_path.to_path_buf(),
                        target: new_media_path.clone(),
                        kind: "audio",
                        copy: false,
                    });
                    let lrc_source = media_old_path.with_extension("lrc");
                    if lrc_source.is_file() {
                        let lrc_target = new_media_path.with_extension("lrc");
                        let lrc_size = file_size(&lrc_source);
                        side.bytes = side.bytes.saturating_add(lrc_size);
                        side.companions.push(OrganizePlanFile {
                            kind: "lrc".into(),
                            source: lrc_source.to_string_lossy().into_owned(),
                            target: lrc_target.to_string_lossy().into_owned(),
                        });
                        side.files.push(PlannedFile {
                            source: lrc_source,
                            target: lrc_target,
                            kind: "lrc",
                            copy: false,
                        });
                    }
                }
            }
            if side_error.is_some() {
                break;
            }
        }
        if let Some(reason) = side_error {
            for side in &sides {
                entries.push(OrganizePlanEntry {
                    source: source_text.clone(),
                    target: side.target_text.clone(),
                    action: OrganizeAction::Conflict,
                    class: Some(side.class),
                    category: side.category.to_string(),
                    tracks: side.tracks.len(),
                    bytes: side.bytes,
                    companions: side.companions.clone(),
                    reason: Some(reason.clone()),
                    reason_code: None,
                });
            }
            continue;
        }

        let source_stays =
            !unknown_tracks.is_empty() || sides.iter().any(|side| side.target_dir == source_dir);
        let cover_files = directory_index
            .as_ref()
            .and_then(|index| index.cover_files(&group.tracks, &source_dir, &album_dirs))
            .unwrap_or_else(|| collect_album_cover_files(&group.tracks, &source_dir, &album_dirs));
        let merging_cover_targets = merge_existing
            && sides
                .iter()
                .any(|side| side.target_dir != source_dir && path_exists(&side.target_dir));
        if merging_cover_targets {
            for side in &mut sides {
                if side.target_dir == source_dir {
                    continue;
                }
                let target_dir_exists = path_exists(&side.target_dir);
                if target_dir_exists && !side.target_dir.is_dir() {
                    continue;
                }
                for cover in &cover_files {
                    let Ok(relative_cover) = cover.strip_prefix(&source_dir) else {
                        continue;
                    };
                    let target = side.target_dir.join(relative_cover);
                    if target_dir_exists && path_exists(&target) {
                        continue;
                    }
                    let size = file_size(cover);
                    side.bytes = side.bytes.saturating_add(size);
                    side.companions.push(OrganizePlanFile {
                        kind: "cover_copy".into(),
                        source: cover.to_string_lossy().into_owned(),
                        target: target.to_string_lossy().into_owned(),
                    });
                    side.files.push(PlannedFile {
                        source: cover.clone(),
                        target,
                        kind: "cover",
                        copy: true,
                    });
                }
            }
        } else if !cover_files.is_empty() && !sides.is_empty() {
            if source_stays {
                for side in &mut sides {
                    if side.target_dir == source_dir {
                        continue;
                    }
                    for cover in &cover_files {
                        let Ok(relative_cover) = cover.strip_prefix(&source_dir) else {
                            continue;
                        };
                        let target = side.target_dir.join(relative_cover);
                        let size = file_size(cover);
                        side.bytes = side.bytes.saturating_add(size);
                        side.companions.push(OrganizePlanFile {
                            kind: "cover_copy".into(),
                            source: cover.to_string_lossy().into_owned(),
                            target: target.to_string_lossy().into_owned(),
                        });
                        side.files.push(PlannedFile {
                            source: cover.clone(),
                            target,
                            kind: "cover",
                            copy: true,
                        });
                    }
                }
            } else {
                let (primary, rest) = sides.split_first_mut().expect("split sides");
                let mut primary_covers: Vec<(PathBuf, PathBuf, u64)> = Vec::new();
                for cover in &cover_files {
                    let Ok(relative_cover) = cover.strip_prefix(&source_dir) else {
                        continue;
                    };
                    let target = primary.target_dir.join(relative_cover);
                    let size = file_size(cover);
                    primary.bytes = primary.bytes.saturating_add(size);
                    primary.companions.push(OrganizePlanFile {
                        kind: "cover".into(),
                        source: cover.to_string_lossy().into_owned(),
                        target: target.to_string_lossy().into_owned(),
                    });
                    primary.files.push(PlannedFile {
                        source: cover.clone(),
                        target: target.clone(),
                        kind: "cover",
                        copy: false,
                    });
                    primary_covers.push((target, relative_cover.to_path_buf(), size));
                }
                for side in rest {
                    for (primary_path, relative_cover, size) in &primary_covers {
                        let target = side.target_dir.join(relative_cover);
                        side.bytes = side.bytes.saturating_add(*size);
                        side.companions.push(OrganizePlanFile {
                            kind: "cover_copy".into(),
                            source: primary_path.to_string_lossy().into_owned(),
                            target: target.to_string_lossy().into_owned(),
                        });
                        side.files.push(PlannedFile {
                            source: primary_path.clone(),
                            target,
                            kind: "cover",
                            copy: true,
                        });
                    }
                }
            }
        }

        let mut local_targets: HashSet<String> = HashSet::new();
        let mut conflict_reason: Option<String> = None;
        for side in &sides {
            if side.target_dir != source_dir {
                if !path_within_os_limit(&side.target_dir) {
                    conflict_reason =
                        Some(format!("目标路径超过系统长度上限：{}", side.target_text));
                    break;
                }
                if path_exists(&side.target_dir) && !(merge_existing && side.target_dir.is_dir()) {
                    conflict_reason = Some(format!("目标专辑目录已存在：{}", side.target_text));
                    break;
                }
                if let Some(parent) = side.target_dir.parent()
                    && let Some(ancestor) = nearest_existing_ancestor(parent)
                    && !ancestor.is_dir()
                {
                    conflict_reason = Some(format!("目标路径不是目录：{}", ancestor.display()));
                    break;
                }
                let merges_existing_dir =
                    merge_existing && path_exists(&side.target_dir) && side.target_dir.is_dir();
                if (!merges_existing_dir && planned_targets.contains(&side.target_text))
                    || !local_targets.insert(side.target_text.clone())
                {
                    conflict_reason = Some(format!(
                        "目标专辑目录与其他计划项冲突：{}",
                        side.target_text
                    ));
                    break;
                }
            }
            for file in &side.files {
                let target_text = file.target.to_string_lossy().into_owned();
                if !path_within_os_limit(&file.target) {
                    conflict_reason = Some(format!("目标路径超过系统长度上限：{target_text}"));
                    break;
                }
                if path_exists(&file.target) {
                    conflict_reason = Some(format!("目标已存在：{target_text}"));
                    break;
                }
                if let Some(parent) = file.target.parent()
                    && let Some(ancestor) = nearest_existing_ancestor(parent)
                    && !ancestor.is_dir()
                {
                    conflict_reason = Some(format!("目标路径不是目录：{}", ancestor.display()));
                    break;
                }
                if planned_targets.contains(&target_text)
                    || !local_targets.insert(target_text.clone())
                {
                    conflict_reason = Some(format!("目标路径与其他计划项冲突：{target_text}"));
                    break;
                }
                if !file.copy && !file.source.is_file() {
                    conflict_reason = Some(format!("源文件不存在：{}", file.source.display()));
                    break;
                }
            }
            if conflict_reason.is_some() {
                break;
            }
        }
        if let Some(reason) = conflict_reason {
            for side in &sides {
                entries.push(OrganizePlanEntry {
                    source: source_text.clone(),
                    target: side.target_text.clone(),
                    action: OrganizeAction::Conflict,
                    class: Some(side.class),
                    category: side.category.to_string(),
                    tracks: side.tracks.len(),
                    bytes: side.bytes,
                    companions: side.companions.clone(),
                    reason: Some(reason.clone()),
                    reason_code: None,
                });
            }
            continue;
        }
        planned_targets.extend(local_targets);

        if let Some(old_row) = album_rows.get(&group.key) {
            album_deletes.push(AlbumKeyDelete {
                album_key: group.key.clone(),
                old_row: Some(old_row.clone()),
            });
        }

        let mut any_side_changes = false;
        for side in sides {
            let has_changes =
                !side.files.is_empty() || !side.track_moves.is_empty() || !side.tags.is_empty();
            if !has_changes {
                continue;
            }
            any_side_changes = true;
            if side.target_dir != source_dir {
                rollback_cleanup_dirs.push(side.target_text.clone());
            }
            entries.push(OrganizePlanEntry {
                source: source_text.clone(),
                target: side.target_text,
                action: OrganizeAction::Move,
                class: Some(side.class),
                category: side.category.to_string(),
                tracks: side.tracks.len(),
                bytes: side.bytes,
                companions: side.companions,
                reason: None,
                reason_code: None,
            });
            file_moves.push(PlannedMove {
                root: root.clone(),
                files: side.files,
                tracks: side.track_moves,
                tags: side.tags,
            });
        }
        if !unknown_tracks.is_empty() {
            entries.push(OrganizePlanEntry {
                source: source_text.clone(),
                target: source_text.clone(),
                action: OrganizeAction::Skip,
                class: Some(VocalClass::Unknown),
                category: CATEGORY_UNKNOWN.to_string(),
                tracks: unknown_tracks.len(),
                bytes: 0,
                companions: Vec::new(),
                reason: Some("未判定曲目暂不迁移，可稍后分类或手动迁移".into()),
                reason_code: Some("unknown".into()),
            });
        } else if !any_side_changes {
            entries.push(OrganizePlanEntry {
                source: source_text.clone(),
                target: source_text.clone(),
                action: OrganizeAction::Skip,
                class: Some(album_class),
                category: class_category(Some(album_class)).to_string(),
                tracks: group.tracks.len(),
                bytes,
                companions: Vec::new(),
                reason: Some("已在分类目录".into()),
                reason_code: Some("already_organized".into()),
            });
        }
        if !source_stays {
            cleanup_dirs.push(source_text);
        }
    }
    if !scope_found {
        return Err(Error::Other(format!(
            "找不到要移动的曲目：{}",
            scope_path.unwrap_or_default()
        )));
    }

    let mut required_by_root: BTreeMap<PathBuf, u64> = BTreeMap::new();
    for planned in &album_moves {
        *required_by_root.entry(planned.root.clone()).or_default() += planned.bytes;
    }
    for planned in &file_moves {
        let bytes = planned
            .files
            .iter()
            .map(|file| file_size(&file.source))
            .fold(0u64, u64::saturating_add);
        *required_by_root.entry(planned.root.clone()).or_default() += bytes;
    }
    let mut space_error = None;
    let mut available_bytes: Option<u64> = None;
    let mut required_bytes = 0u64;
    for (root, required) in &required_by_root {
        required_bytes = required_bytes.saturating_add(*required);
        if let Some(free) = available_space(root) {
            available_bytes = Some(available_bytes.map_or(free, |current| current.min(free)));
            if *required > free && space_error.is_none() {
                space_error = Some(format!(
                    "目标空间不足：{} 需要 {} 字节，当前可用 {} 字节",
                    root.display(),
                    required,
                    free
                ));
            }
        }
    }

    let mut summary = OrganizeSummary::default();
    for entry in &entries {
        match entry.action {
            OrganizeAction::Move => {
                summary.movable += 1;
                summary.tracks += entry.tracks;
                summary.bytes = summary.bytes.saturating_add(entry.bytes);
            }
            OrganizeAction::Skip => summary.skipped += 1,
            OrganizeAction::Conflict => summary.conflicts += 1,
        }
    }
    summary.files = album_moves
        .iter()
        .map(|planned| planned.file_count)
        .sum::<usize>()
        + file_moves
            .iter()
            .map(|planned| planned.files.len())
            .sum::<usize>();
    let space_ok = space_error.is_none();
    let token = plan_token(
        OrganizeMode::Album,
        &entries,
        &file_moves,
        &album_moves,
        &album_deletes,
    );
    let entries_total = entries.len();
    let public = OrganizePlan {
        mode: OrganizeMode::Album,
        token,
        entries,
        entries_total,
        entries_truncated: false,
        summary,
        required_bytes,
        available_bytes,
        space_ok,
        space_error,
    };
    Ok(BuiltPlan {
        mode: OrganizeMode::Album,
        public,
        moves: file_moves,
        album_moves,
        album_deletes,
        cleanup_dirs,
        rollback_cleanup_dirs,
    })
}

#[cfg(unix)]
fn sync_parent_dir(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = fs::File::open(parent)
    {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_path: &Path) {}

fn copy_symlink(source: &Path, target: &Path) -> Result<()> {
    let link = fs::read_link(source)
        .map_err(|error| Error::Other(format!("读取符号链接失败 {}: {error}", source.display())))?;
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&link, target).map_err(|error| {
            Error::Other(format!(
                "复制符号链接失败 {} -> {}: {error}",
                source.display(),
                target.display()
            ))
        })?;
    }
    #[cfg(windows)]
    {
        let is_dir = fs::metadata(source)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        let result = if is_dir {
            std::os::windows::fs::symlink_dir(&link, target)
        } else {
            std::os::windows::fs::symlink_file(&link, target)
        };
        result.map_err(|error| {
            Error::Other(format!(
                "复制符号链接失败 {} -> {}: {error}",
                source.display(),
                target.display()
            ))
        })?;
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, target, link);
        return Err(Error::Other(format!(
            "当前平台不支持复制符号链接：{}",
            source.display()
        )));
    }
    Ok(())
}

fn copy_to_new_file(source: &Path, target: &Path) -> Result<()> {
    let mut input = fs::File::open(source)
        .map_err(|error| Error::Other(format!("打开源文件失败 {}: {error}", source.display())))?;
    let mut output = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|error| Error::Other(format!("创建目标文件失败 {}: {error}", target.display())))?;
    let result = (|| -> std::io::Result<()> {
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()
    })();
    drop(output);
    if let Err(error) = result {
        let _ = fs::remove_file(target);
        return Err(Error::Other(format!(
            "复制失败 {} -> {}: {error}",
            source.display(),
            target.display()
        )));
    }
    if let Ok(meta) = fs::metadata(source) {
        let _ = fs::set_permissions(target, meta.permissions());
    }
    Ok(())
}

fn copy_file(source: &Path, target: &Path) -> Result<()> {
    if path_exists(target) {
        return Err(Error::Other(format!(
            "复制失败：目标已存在：{}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    let temp = temp_sibling(target);
    clear_temp(&temp)?;
    if let Err(error) = copy_to_new_file(source, &temp) {
        let _ = clear_temp(&temp);
        return Err(error);
    }
    if let Err(error) = rename_no_replace(&temp, target) {
        let _ = clear_temp(&temp);
        return Err(Error::Other(format!(
            "复制失败 {} -> {}: {error}",
            source.display(),
            target.display()
        )));
    }
    sync_parent_dir(target);
    Ok(())
}

fn copy_dir_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)
        .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", target.display())))?;
    let mut stack = vec![(source.to_path_buf(), target.to_path_buf())];
    while let Some((from_dir, to_dir)) = stack.pop() {
        let entries = fs::read_dir(&from_dir).map_err(|error| {
            Error::Other(format!("读取目录失败 {}: {error}", from_dir.display()))
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::Other(format!("读取目录项失败 {}: {error}", from_dir.display()))
            })?;
            let from = entry.path();
            let to = to_dir.join(entry.file_name());
            let meta = fs::symlink_metadata(&from).map_err(|error| {
                Error::Other(format!("读取元数据失败 {}: {error}", from.display()))
            })?;
            if meta.file_type().is_symlink() {
                copy_symlink(&from, &to)?;
            } else if meta.is_dir() {
                fs::create_dir_all(&to).map_err(|error| {
                    Error::Other(format!("创建目录失败 {}: {error}", to.display()))
                })?;
                stack.push((from, to));
            } else if meta.is_file() {
                copy_to_new_file(&from, &to)?;
            } else {
                return Err(Error::Other(format!(
                    "不支持的特殊文件，无法跨设备复制：{}",
                    from.display()
                )));
            }
        }
    }
    Ok(())
}

fn temp_sibling(target: &Path) -> PathBuf {
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("move");
    target.with_file_name(format!(".{name}.v1vid-tmp"))
}

fn clear_temp(temp: &Path) -> Result<()> {
    match fs::symlink_metadata(temp) {
        Ok(meta) if meta.is_dir() => fs::remove_dir_all(temp)
            .map_err(|error| Error::Other(format!("清理临时目录失败 {}: {error}", temp.display()))),
        Ok(_) => fs::remove_file(temp)
            .map_err(|error| Error::Other(format!("清理临时文件失败 {}: {error}", temp.display()))),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        Err(error) => Err(Error::Other(format!(
            "检查临时路径失败 {}: {error}",
            temp.display()
        ))),
    }
}

fn remove_path(path: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

#[cfg(target_os = "linux")]
fn rename_no_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let src = CString::new(source.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidInput, "source path contains NUL"))?;
    let dst = CString::new(target.as_os_str().as_bytes())
        .map_err(|_| std::io::Error::new(ErrorKind::InvalidInput, "target path contains NUL"))?;
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            src.as_ptr(),
            libc::AT_FDCWD,
            dst.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        return Ok(());
    }
    let error = std::io::Error::last_os_error();
    if matches!(
        error.raw_os_error(),
        Some(libc::ENOSYS) | Some(libc::EINVAL)
    ) {
        if path_exists(target) {
            return Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "target exists",
            ));
        }
        return fs::rename(source, target);
    }
    Err(error)
}

#[cfg(not(target_os = "linux"))]
fn rename_no_replace(source: &Path, target: &Path) -> std::io::Result<()> {
    if path_exists(target) {
        return Err(std::io::Error::new(
            ErrorKind::AlreadyExists,
            "target exists",
        ));
    }
    fs::rename(source, target)
}

fn move_file(source: &Path, target: &Path) -> Result<()> {
    if path_exists(target) {
        return Err(Error::Other(format!(
            "移动失败：目标已存在：{}",
            target.display()
        )));
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    let meta = fs::symlink_metadata(source)
        .map_err(|error| Error::Other(format!("读取源路径失败 {}: {error}", source.display())))?;
    match rename_no_replace(source, target) {
        Ok(()) => {
            sync_parent_dir(target);
            sync_parent_dir(source);
            Ok(())
        }
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let temp = temp_sibling(target);
            clear_temp(&temp)?;
            let copy_result = if meta.file_type().is_symlink() {
                copy_symlink(source, &temp)
            } else if meta.is_dir() {
                copy_dir_tree(source, &temp)
            } else if meta.is_file() {
                copy_to_new_file(source, &temp)
            } else {
                Err(Error::Other(format!(
                    "不支持的源文件类型：{}",
                    source.display()
                )))
            };
            if let Err(error) = copy_result {
                let _ = clear_temp(&temp);
                return Err(error);
            }
            if let Err(error) = rename_no_replace(&temp, target) {
                let _ = clear_temp(&temp);
                return Err(Error::Other(format!(
                    "移动失败 {} -> {}: {error}",
                    source.display(),
                    target.display()
                )));
            }
            sync_parent_dir(target);
            let remove_result = if meta.is_dir() {
                fs::remove_dir_all(source)
            } else {
                fs::remove_file(source)
            };
            if let Err(error) = remove_result {
                // The source is intact. Try to remove the just-created target
                // so we do not leave both copies and block recovery.
                return Err(match remove_path(target) {
                    Ok(()) => {
                        sync_parent_dir(target);
                        Error::Other(format!(
                            "删除源路径失败 {}: {error}；已撤销目标副本",
                            source.display()
                        ))
                    }
                    Err(undo_error) => Error::Other(format!(
                        "删除源路径失败 {}: {error}；且撤销目标 {} 失败：{undo_error}",
                        source.display(),
                        target.display()
                    )),
                });
            }
            sync_parent_dir(source);
            Ok(())
        }
        Err(error) => Err(Error::Other(format!(
            "移动失败 {} -> {}: {error}",
            source.display(),
            target.display()
        ))),
    }
}

#[cfg(target_os = "linux")]
fn available_space(path: &Path) -> Option<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let ancestor = nearest_existing_ancestor(path)?;
    let text = CString::new(ancestor.as_os_str().as_bytes()).ok()?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(text.as_ptr(), &mut stats) };
    (result == 0).then_some(stats.f_bavail.saturating_mul(stats.f_frsize))
}

#[cfg(windows)]
fn available_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    use windows::core::PCWSTR;

    let ancestor = nearest_existing_ancestor(path)?;
    let wide: Vec<u16> = ancestor
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut free = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut free), None, None).ok()?;
    }
    Some(free)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn available_space(_path: &Path) -> Option<u64> {
    None
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

fn journal_path(directory: &Path, id: &str) -> PathBuf {
    directory.join(format!("{id}.json"))
}

fn journal_checksum(journal: &OrganizeJournal) -> Result<String> {
    let mut copy = journal.clone();
    if copy.format.is_empty() {
        copy.format = JOURNAL_FORMAT.into();
    }
    if copy.version == 0 {
        copy.version = JOURNAL_VERSION;
    }
    copy.checksum.clear();
    let bytes = serde_json::to_vec(&copy)?;
    let mut hash = 0xcbf29ce484222325u64;
    hash_file_bytes(&bytes, &mut hash);
    Ok(format!("{hash:016x}"))
}

fn write_journal(directory: &Path, journal: &OrganizeJournal) -> Result<()> {
    fs::create_dir_all(directory)?;
    let target = journal_path(directory, &journal.id);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let temporary = target.with_extension(format!("json.tmp-{}-{nanos}", std::process::id()));
    let mut normalized = journal.clone();
    normalized.format = JOURNAL_FORMAT.into();
    normalized.version = JOURNAL_VERSION;
    normalized.checksum = journal_checksum(&normalized)?;
    let bytes = serde_json::to_vec_pretty(&normalized)?;
    let write_result = (|| -> std::io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    if let Err(error) = fs::rename(&temporary, &target) {
        let _ = fs::remove_file(&temporary);
        return Err(error.into());
    }
    sync_parent_dir(&target);
    Ok(())
}

fn load_journal(path: &Path) -> Result<OrganizeJournal> {
    let bytes = fs::read(path)?;
    let journal: OrganizeJournal = serde_json::from_slice(&bytes)?;
    if journal.format.is_empty() && journal.version <= 1 {
        // Legacy journals predate the integrity envelope and stay readable so
        // their history and manual rollback remain available.
        return Ok(journal);
    }
    if journal.format != JOURNAL_FORMAT {
        return Err(Error::Other(format!(
            "organize journal {}: 格式标识无效",
            path.display()
        )));
    }
    if !(LEGACY_INTEGRITY_JOURNAL_VERSION..=JOURNAL_VERSION).contains(&journal.version) {
        return Err(Error::Other(format!(
            "organize journal {}: 不支持的版本 {}",
            path.display(),
            journal.version
        )));
    }
    if journal.checksum.is_empty() {
        return Err(Error::Other(format!(
            "organize journal {}: 缺少校验和",
            path.display()
        )));
    }
    let expected = journal_checksum(&journal)?;
    if expected != journal.checksum {
        return Err(Error::Other(format!(
            "organize journal {}: 校验和不匹配",
            path.display()
        )));
    }
    Ok(journal)
}

fn scan_journals(directory: &Path) -> Vec<(PathBuf, OrganizeJournal)> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut journals = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() || !extension_is(&path, "json") {
            continue;
        }
        match load_journal(&path) {
            Ok(journal) => journals.push((path, journal)),
            Err(error) => tracing::warn!("organize journal {}: {error}", path.display()),
        }
    }
    journals.sort_by(|left, right| {
        (left.1.created_at, left.1.id.as_str()).cmp(&(right.1.created_at, right.1.id.as_str()))
    });
    journals
}

fn journal_summaries(
    directory: &Path,
) -> (
    Option<OrganizeJournalSummary>,
    Option<OrganizeJournalSummary>,
) {
    let journals = scan_journals(directory);
    let last = journals.last().map(|(_, journal)| journal.summary());
    let rollback = journals
        .iter()
        .rev()
        .find(|(_, journal)| {
            matches!(
                journal.state.as_str(),
                "applied" | "applying" | "rolling_back"
            )
        })
        .map(|(_, journal)| journal.summary());
    (last, rollback)
}

fn prune_journals(directory: &Path) {
    let journals = scan_journals(directory);
    let mut units: Vec<Vec<(PathBuf, OrganizeJournal)>> = Vec::new();
    let mut operation_positions: HashMap<String, usize> = HashMap::new();
    for (path, journal) in journals {
        if journal.operation_id.is_empty() {
            units.push(vec![(path, journal)]);
            continue;
        }
        if let Some(&position) = operation_positions.get(&journal.operation_id) {
            units[position].push((path, journal));
            continue;
        }
        let position = units.len();
        operation_positions.insert(journal.operation_id.clone(), position);
        units.push(vec![(path, journal)]);
    }
    if units.len() <= JOURNAL_KEEP {
        return;
    }
    let mut remove = units.len() - JOURNAL_KEEP;
    for unit in units {
        if remove == 0 {
            break;
        }
        // Never prune an operation that is still mid-flight or awaiting
        // recovery; only settled operation groups are eligible.
        if unit
            .iter()
            .any(|(_, journal)| matches!(journal.state.as_str(), "applying" | "rolling_back"))
        {
            continue;
        }
        for (path, _) in unit {
            let _ = fs::remove_file(path);
        }
        remove -= 1;
    }
}

fn new_journal_id(directory: &Path) -> String {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let base = format!("{stamp}-{}", std::process::id());
    let mut id = base.clone();
    let mut suffix = 1usize;
    while journal_path(directory, &id).exists() {
        id = format!("{base}-{suffix}");
        suffix += 1;
    }
    id
}

fn journal_paths(journal: &OrganizeJournal) -> Vec<String> {
    let mut paths = Vec::new();
    for file in &journal.files {
        if !file.source.is_empty() {
            paths.push(file.source.clone());
        }
        if !file.target.is_empty() {
            paths.push(file.target.clone());
        }
    }
    for track in &journal.tracks {
        for path in [
            Some(&track.old_path),
            Some(&track.new_path),
            track.old_media.as_ref(),
            track.new_media.as_ref(),
        ]
        .into_iter()
        .flatten()
        {
            if !path.is_empty() {
                paths.push(path.clone());
            }
        }
    }
    paths
}

fn path_lineage(path: &str, lineage: &mut HashSet<PathBuf>) {
    let path = PathBuf::from(path);
    let mut current = Some(path.as_path());
    while let Some(part) = current {
        if part.as_os_str().is_empty() {
            break;
        }
        lineage.insert(part.to_path_buf());
        current = part.parent();
    }
}

fn journal_overlaps(lineage: &HashSet<PathBuf>, other: &OrganizeJournal) -> bool {
    journal_paths(other).iter().any(|path| {
        let mut current = Some(Path::new(path));
        while let Some(part) = current {
            if part.as_os_str().is_empty() {
                break;
            }
            if lineage.contains(part) {
                return true;
            }
            current = part.parent();
        }
        false
    })
}

/// A newer non-rolled-back journal touching any path of `selected` means the
/// old absolute paths are no longer trustworthy until that newer operation is
/// rolled back first.
fn newer_overlapping_journal(
    directory: &Path,
    selected: &OrganizeJournal,
) -> Option<(String, String)> {
    let mut lineage = HashSet::new();
    for path in journal_paths(selected) {
        path_lineage(&path, &mut lineage);
    }
    if lineage.is_empty() {
        return None;
    }
    let selected_key = (selected.created_at, selected.id.as_str());
    scan_journals(directory)
        .into_iter()
        .filter_map(|(_, journal)| {
            if journal.id == selected.id
                || journal.state == "rolled_back"
                || (!selected.operation_id.is_empty()
                    && journal.operation_id == selected.operation_id)
            {
                return None;
            }
            let key = (journal.created_at, journal.id.as_str());
            if key <= selected_key {
                return None;
            }
            journal_overlaps(&lineage, &journal).then_some((journal.id, journal.state))
        })
        .next()
}

fn is_recoverable_journal(journal: &OrganizeJournal) -> bool {
    (LEGACY_INTEGRITY_JOURNAL_VERSION..=JOURNAL_VERSION).contains(&journal.version)
        && matches!(journal.state.as_str(), "applying" | "rolling_back")
}

fn cleanup_journal_temps(journal: &OrganizeJournal) {
    for file in &journal.files {
        let temp = temp_sibling(Path::new(&file.target));
        let _ = clear_temp(&temp);
    }
    for (index, tag) in journal.tags.iter().enumerate() {
        let temp = tag_temp_path(Path::new(&tag.path), &journal.id, index);
        let _ = fs::remove_file(temp);
    }
}

fn recover_journal_entry(
    path: &Path,
    mut journal: OrganizeJournal,
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    job: Option<&OrganizeJob>,
    errors: &mut Vec<(String, String)>,
) {
    cleanup_journal_temps(&journal);
    journal.state = "rolling_back".into();
    journal.updated_at = now_secs();
    journal.error = None;
    if let Err(error) = write_journal(journal_dir, &journal) {
        errors.push((journal.id.clone(), error.to_string()));
        return;
    }
    match run_rollback(db, player, path, &journal, job) {
        Ok(()) => tracing::info!("organize recovered interrupted journal {}", journal.id),
        Err(error) => {
            tracing::warn!("organize recover {}: {error}", journal.id);
            errors.push((journal.id.clone(), error.to_string()));
        }
    }
}

fn recover_interrupted_journals(
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    job: Option<&OrganizeJob>,
) -> Vec<(String, String)> {
    let journals = scan_journals(journal_dir);
    let mut errors = Vec::new();
    let mut handled_ops: HashSet<String> = HashSet::new();
    for (path, journal) in journals.iter().rev() {
        if !journal.operation_id.is_empty() {
            if !handled_ops.insert(journal.operation_id.clone()) {
                continue;
            }
            let mut members: Vec<(PathBuf, OrganizeJournal)> = journals
                .iter()
                .filter(|(_, member)| {
                    member.operation_id == journal.operation_id && member.state != "rolled_back"
                })
                .cloned()
                .collect();
            if !members
                .iter()
                .any(|(_, member)| is_recoverable_journal(member))
            {
                continue;
            }
            members.sort_by(|(_, left), (_, right)| {
                let left_key = (
                    left.batch_index.unwrap_or(usize::MAX),
                    left.created_at,
                    left.id.as_str(),
                );
                let right_key = (
                    right.batch_index.unwrap_or(usize::MAX),
                    right.created_at,
                    right.id.as_str(),
                );
                right_key.cmp(&left_key)
            });
            for (member_path, member) in members {
                recover_journal_entry(
                    &member_path,
                    member,
                    db,
                    player,
                    journal_dir,
                    job,
                    &mut errors,
                );
            }
        } else if is_recoverable_journal(journal) {
            recover_journal_entry(
                path,
                journal.clone(),
                db,
                player,
                journal_dir,
                job,
                &mut errors,
            );
        }
    }
    errors
}

#[cfg(test)]
struct JournalParts {
    files: Vec<JournalFile>,
    tracks: Vec<TrackPathMove>,
    albums: Vec<AlbumKeyMove>,
    album_deletes: Vec<AlbumKeyDelete>,
    tags: Vec<PlannedTagWrite>,
    bytes: u64,
    cleanup_dirs: Vec<String>,
    rollback_cleanup_dirs: Vec<String>,
}

#[derive(Default)]
struct JournalBatchBuilder {
    files: Vec<JournalFile>,
    tracks: Vec<TrackPathMove>,
    albums: Vec<AlbumKeyMove>,
    tags: Vec<PlannedTagWrite>,
    bytes: u64,
    units: usize,
}

impl JournalBatchBuilder {
    fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.tracks.is_empty()
            && self.albums.is_empty()
            && self.tags.is_empty()
    }

    fn push_move(&mut self, planned: PlannedMove) {
        self.units += planned.files.len() + planned.tracks.len() + planned.tags.len();
        for file in &planned.files {
            self.bytes = self.bytes.saturating_add(file_size(&file.source));
            self.files.push(journal_file(
                &file.source,
                &file.target,
                file.kind,
                file.copy,
            ));
        }
        self.tracks.extend(planned.tracks);
        self.tags.extend(planned.tags);
    }

    fn push_album_move(&mut self, planned: PlannedAlbumMove) {
        self.units += 1 + planned.tracks.len() + planned.tags.len();
        self.bytes = self.bytes.saturating_add(planned.bytes);
        self.files.push(journal_file(
            &planned.source_dir,
            &planned.target_dir,
            "album",
            false,
        ));
        self.tracks.extend(planned.tracks);
        self.tags.extend(planned.tags);
        self.albums.push(planned.album);
    }
}

#[cfg(test)]
fn built_journal_parts(built: &BuiltPlan) -> JournalParts {
    if built.mode == OrganizeMode::File {
        debug_assert!(built.album_moves.is_empty());
    }
    let mut files = Vec::new();
    let mut tracks = Vec::new();
    let mut albums = Vec::new();
    let mut tags = Vec::new();
    let album_deletes = built.album_deletes.clone();
    for planned in &built.moves {
        for file in &planned.files {
            files.push(journal_file(
                &file.source,
                &file.target,
                file.kind,
                file.copy,
            ));
        }
        tracks.extend(planned.tracks.iter().cloned());
        tags.extend(planned.tags.iter().cloned());
    }
    for planned in &built.album_moves {
        files.push(journal_file(
            &planned.source_dir,
            &planned.target_dir,
            "album",
            false,
        ));
        tracks.extend(planned.tracks.iter().cloned());
        tags.extend(planned.tags.iter().cloned());
        albums.push(planned.album.clone());
    }
    let bytes = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.action == OrganizeAction::Move)
        .map(|entry| entry.bytes)
        .fold(0u64, u64::saturating_add);
    JournalParts {
        files,
        tracks,
        albums,
        album_deletes,
        tags,
        bytes,
        cleanup_dirs: built.cleanup_dirs.clone(),
        rollback_cleanup_dirs: built.rollback_cleanup_dirs.clone(),
    }
}

/// Background apply/rollback worker shared by the daemon and status polls.
pub struct OrganizeJob {
    running: AtomicBool,
    planning: AtomicBool,
    status: Mutex<OrganizeStatus>,
    plan_result: Mutex<Option<OrganizePlan>>,
    journal_dir: PathBuf,
}

impl OrganizeJob {
    pub fn new() -> Arc<Self> {
        let journal_dir = paths::organize_journal_dir();
        let (last_journal, rollback_journal) = journal_summaries(&journal_dir);
        Arc::new(Self {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus {
                last_journal,
                rollback_journal,
                ..OrganizeStatus::default()
            }),
            plan_result: Mutex::new(None),
            journal_dir,
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn planning(&self) -> bool {
        self.planning.load(Ordering::Acquire)
    }

    pub fn busy(&self) -> bool {
        self.running() || self.planning()
    }

    fn clear_plan(&self) {
        if let Ok(mut slot) = self.plan_result.lock() {
            *slot = None;
        }
    }

    pub(crate) fn take_plan_result(&self) -> Option<OrganizePlan> {
        self.plan_result
            .lock()
            .ok()
            .and_then(|mut slot| slot.take())
    }

    /// Starts the read-only plan on a background worker so a large library
    /// never keeps an IPC request open; clients poll status and collect the
    /// compacted result with `take_plan_result`.
    pub(crate) fn start_plan(
        self: &Arc<Self>,
        db: Arc<Db>,
        roots: Vec<PathBuf>,
        mode: OrganizeMode,
        playback_status: PlaybackStatus,
        current_track: Option<Track>,
    ) -> bool {
        if self
            .planning
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.running() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| {
                status.last_error = Some("文件移动任务正在运行，请先等待完成".into())
            });
            return false;
        }
        self.clear_plan();
        self.update_status(|status| {
            status.planning = true;
            status.operation = Some("plan".into());
            status.total = 0;
            status.done = 0;
            status.moved = 0;
            status.errors = 0;
            status.current = Some("正在生成整理计划…".into());
            status.last_error = None;
            status.journal_id = None;
        });
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-plan".into())
            .spawn(move || {
                let result =
                    build_plan_mode(&db, &roots, playback_status, current_track.as_ref(), mode);
                match result {
                    Ok(built) => {
                        let compact = compact_plan(built.public);
                        if let Ok(mut slot) = job.plan_result.lock() {
                            *slot = Some(compact);
                        }
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.current = Some("整理计划已生成".into());
                            status.last_error = None;
                        });
                    }
                    Err(error) => {
                        job.update_status(|status| {
                            status.planning = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
                job.planning.store(false, Ordering::Release);
            });
        if spawned.is_err() {
            self.planning.store(false, Ordering::Release);
            self.update_status(|status| {
                status.planning = false;
                status.operation = None;
                status.current = None;
                status.last_error = Some("无法启动整理计划线程".into());
            });
            return false;
        }
        true
    }

    pub fn status(&self) -> OrganizeStatus {
        self.status
            .lock()
            .map(|status| status.clone())
            .unwrap_or_default()
    }

    fn update_status(&self, edit: impl FnOnce(&mut OrganizeStatus)) {
        if let Ok(mut status) = self.status.lock() {
            edit(&mut status);
        }
    }

    fn refresh_journals(&self) {
        let (last_journal, rollback_journal) = journal_summaries(&self.journal_dir);
        self.update_status(|status| {
            status.last_journal = last_journal;
            status.rollback_journal = rollback_journal;
        });
    }

    fn prepare_apply_journals(
        &self,
        built: BuiltPlan,
        operation_id: &str,
    ) -> Result<Vec<OrganizeJournal>> {
        self.prepare_apply_journals_with_limit(built, operation_id, APPLY_BATCH_MAX_UNITS)
    }

    fn prepare_apply_journals_with_limit(
        &self,
        built: BuiltPlan,
        operation_id: &str,
        max_units: usize,
    ) -> Result<Vec<OrganizeJournal>> {
        let max_units = max_units.max(1);
        if let Some((_, pending)) = scan_journals(&self.journal_dir)
            .into_iter()
            .rev()
            .find(|(_, journal)| is_recoverable_journal(journal))
        {
            return Err(Error::Other(format!(
                "存在未完成的整理日志 {}（{}），请先回滚或重新启动恢复",
                pending.id, pending.state
            )));
        }
        let BuiltPlan {
            moves,
            album_moves,
            album_deletes,
            cleanup_dirs,
            rollback_cleanup_dirs,
            ..
        } = built;
        let mut batches: Vec<JournalBatchBuilder> = Vec::new();
        let mut current = JournalBatchBuilder::default();
        for planned in moves {
            let weight = planned.files.len() + planned.tracks.len() + planned.tags.len();
            if !current.is_empty() && current.units + weight > max_units {
                batches.push(std::mem::take(&mut current));
            }
            current.push_move(planned);
        }
        for planned in album_moves {
            let weight = 1 + planned.tracks.len() + planned.tags.len();
            if !current.is_empty() && current.units + weight > max_units {
                batches.push(std::mem::take(&mut current));
            }
            current.push_album_move(planned);
        }
        if !current.is_empty() || batches.is_empty() {
            batches.push(current);
        }
        let batch_total = batches.len();
        let now = now_secs();
        let mut journals = Vec::with_capacity(batch_total);
        let mut created: Vec<String> = Vec::with_capacity(batch_total);
        for (index, batch) in batches.into_iter().enumerate() {
            let first = index == 0;
            let last = index + 1 == batch_total;
            let id = new_journal_id(&self.journal_dir);
            let journal = OrganizeJournal {
                format: JOURNAL_FORMAT.into(),
                version: JOURNAL_VERSION,
                checksum: String::new(),
                id: id.clone(),
                operation_id: operation_id.to_string(),
                batch_index: Some(index),
                batch_total: Some(batch_total),
                created_at: now,
                updated_at: now,
                state: "applying".into(),
                phase: Some("prepared".into()),
                files: batch.files,
                tracks: batch.tracks,
                albums: batch.albums,
                album_deletes: if first {
                    album_deletes.clone()
                } else {
                    Vec::new()
                },
                tags: batch.tags,
                bytes: batch.bytes,
                error: None,
                warnings: Vec::new(),
                cleanup_dirs: if last {
                    cleanup_dirs.clone()
                } else {
                    Vec::new()
                },
                rollback_cleanup_dirs: if first {
                    rollback_cleanup_dirs.clone()
                } else {
                    Vec::new()
                },
            };
            if let Err(error) = write_journal(&self.journal_dir, &journal) {
                for created_id in &created {
                    let _ = fs::remove_file(journal_path(&self.journal_dir, created_id));
                }
                return Err(error);
            }
            created.push(id);
            journals.push(journal);
        }
        Ok(journals)
    }

    fn install_apply_status(&self, journals: &[OrganizeJournal]) {
        let total: usize = journals.iter().map(|journal| journal.files.len()).sum();
        let journal_id = journals.first().map(|journal| journal.id.clone());
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("apply".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id,
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });
    }

    fn finish_apply_job(&self, result: Result<()>) {
        self.running.store(false, Ordering::Release);
        match result {
            Ok(()) => self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.current = None;
            }),
            Err(error) => {
                tracing::warn!("organize apply: {error}");
                self.update_status(|status| {
                    status.running = false;
                    status.operation = None;
                    status.current = None;
                    status.errors += 1;
                    status.last_error = Some(error.to_string());
                });
            }
        }
        self.refresh_journals();
        prune_journals(&self.journal_dir);
    }

    pub(crate) fn start_apply(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Arc<Player>,
        built: BuiltPlan,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        let operation_id = format!("op-{}", new_journal_id(&self.journal_dir));
        let journals = match self.prepare_apply_journals(built, &operation_id) {
            Ok(journals) => journals,
            Err(error) => {
                self.running.store(false, Ordering::Release);
                self.update_status(|status| status.last_error = Some(error.to_string()));
                return false;
            }
        };
        self.install_apply_status(&journals);
        let journal_ids: Vec<String> = journals.iter().map(|journal| journal.id.clone()).collect();

        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let result = run_apply_batches(&job, &db, Some(&player), &journal_dir, &journals);
                job.finish_apply_job(result);
            });

        if let Err(error) = spawned {
            for id in &journal_ids {
                let _ = fs::remove_file(journal_path(&self.journal_dir, id));
            }
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.last_error = Some(error.to_string());
            });
            return false;
        }
        true
    }

    /// Confirms a previously previewed plan token entirely on the background
    /// worker: the full plan is rebuilt and checked there, so `apply` never
    /// holds a large library's verification work inside an IPC request.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn start_apply_verified(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Option<Arc<Player>>,
        roots: Vec<PathBuf>,
        playback_status: PlaybackStatus,
        current_track: Option<Track>,
        modes: Vec<OrganizeMode>,
        token: String,
    ) -> bool {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("verify".into()),
                total: 0,
                done: 0,
                moved: 0,
                errors: 0,
                current: Some("正在校验整理计划…".into()),
                last_error: None,
                journal_id: None,
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });
        let job = self.clone();
        let journal_dir = self.journal_dir.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-verify".into())
            .spawn(move || {
                let verified = (|| -> Result<Vec<OrganizeJournal>> {
                    let mut matched = None;
                    for mode in modes {
                        let built = build_plan_mode(
                            &db,
                            &roots,
                            playback_status,
                            current_track.as_ref(),
                            mode,
                        )?;
                        if built.public.token == token {
                            matched = Some(built);
                            break;
                        }
                    }
                    let Some(built) = matched else {
                        return Err(Error::Other("移动计划已变化，请重新预览".into()));
                    };
                    if built.public.summary.conflicts > 0 {
                        let detail = built
                            .public
                            .entries
                            .iter()
                            .find(|entry| entry.action == OrganizeAction::Conflict)
                            .and_then(|entry| entry.reason.as_deref())
                            .unwrap_or("存在冲突");
                        return Err(Error::Other(format!(
                            "计划存在 {} 个冲突，不能移动：{detail}",
                            built.public.summary.conflicts
                        )));
                    }
                    if !built.public.space_ok {
                        return Err(Error::Other(
                            built
                                .public
                                .space_error
                                .clone()
                                .unwrap_or_else(|| "目标空间不足".into()),
                        ));
                    }
                    if built.moves.is_empty() && built.album_moves.is_empty() {
                        return Err(Error::Other("计划中没有可移动的文件".into()));
                    }
                    let operation_id = format!("op-{}", new_journal_id(&job.journal_dir));
                    job.prepare_apply_journals(built, &operation_id)
                })();
                match verified {
                    Ok(journals) => {
                        job.install_apply_status(&journals);
                        let result = run_apply_batches(
                            &job,
                            &db,
                            player.as_deref(),
                            &journal_dir,
                            &journals,
                        );
                        job.finish_apply_job(result);
                    }
                    Err(error) => job.finish_apply_job(Err(error)),
                }
            });
        if spawned.is_err() {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.current = None;
                status.last_error = Some("无法启动整理验证线程".into());
            });
            return false;
        }
        true
    }

    pub(crate) fn start_recovery(self: &Arc<Self>, db: Arc<Db>, player: Arc<Player>) -> bool {
        if !scan_journals(&self.journal_dir)
            .iter()
            .any(|(_, journal)| is_recoverable_journal(journal))
        {
            return false;
        }
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return false;
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return false;
        }
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("recover".into()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
                ..OrganizeStatus::default()
            };
        });
        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize-recover".into())
            .spawn(move || {
                let errors =
                    recover_interrupted_journals(&db, Some(&player), &job.journal_dir, Some(&job));
                job.running.store(false, Ordering::Release);
                job.update_status(|status| {
                    status.running = false;
                    status.operation = None;
                    status.current = None;
                    if let Some((id, error)) = errors.first() {
                        status.errors += errors.len();
                        status.last_error = Some(format!("恢复日志 {id} 失败：{error}"));
                    }
                });
                job.refresh_journals();
                prune_journals(&job.journal_dir);
            });
        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.operation = None;
                status.last_error = Some(error.to_string());
            });
            return false;
        }
        true
    }

    pub(crate) fn start_rollback(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Option<Arc<Player>>,
        requested_id: Option<String>,
    ) -> Result<bool> {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }
        if self.planning() {
            self.running.store(false, Ordering::Release);
            return Ok(false);
        }

        let journals = scan_journals(&self.journal_dir);
        let selected = match requested_id {
            Some(id) => journals
                .iter()
                .find(|(_, journal)| journal.id == id)
                .cloned(),
            None => journals
                .iter()
                .rev()
                .find(|(_, journal)| {
                    matches!(
                        journal.state.as_str(),
                        "applied" | "applying" | "rolling_back"
                    )
                })
                .cloned(),
        };
        let Some((path, journal)) = selected else {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other("没有可回滚的文件移动日志".into()));
        };
        if let Some((blocker, state)) = newer_overlapping_journal(&self.journal_dir, &journal) {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other(format!(
                "存在后续未回滚的文件移动日志 {blocker}（{state}），请先回滚较新的操作"
            )));
        }

        let mut group: Vec<(PathBuf, OrganizeJournal)> = if journal.operation_id.is_empty() {
            vec![(path.clone(), journal.clone())]
        } else {
            journals
                .iter()
                .filter(|(_, member)| {
                    member.operation_id == journal.operation_id && member.state != "rolled_back"
                })
                .cloned()
                .collect()
        };
        if group.is_empty() {
            group.push((path, journal.clone()));
        }
        group.sort_by(|(_, left), (_, right)| {
            let left_key = (
                left.batch_index.unwrap_or(usize::MAX),
                left.created_at,
                left.id.as_str(),
            );
            let right_key = (
                right.batch_index.unwrap_or(usize::MAX),
                right.created_at,
                right.id.as_str(),
            );
            right_key.cmp(&left_key)
        });

        let mut previous: Vec<OrganizeJournal> = Vec::with_capacity(group.len());
        for (_, member) in &mut group {
            let before = member.clone();
            member.state = "rolling_back".into();
            member.updated_at = now_secs();
            member.error = None;
            if let Err(error) = write_journal(&self.journal_dir, member) {
                for saved in &previous {
                    let _ = write_journal(&self.journal_dir, saved);
                }
                self.running.store(false, Ordering::Release);
                return Err(error);
            }
            previous.push(before);
        }

        let total: usize = group.iter().map(|(_, member)| member.files.len()).sum();
        let journal_id = journal.id.clone();
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                planning: false,
                operation: Some("rollback".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(journal_id.clone()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let mut result = Ok(());
                for (member_path, member) in group {
                    if let Err(error) =
                        run_rollback(&db, player.as_deref(), &member_path, &member, Some(&job))
                    {
                        result = Err(error);
                        break;
                    }
                }
                job.running.store(false, Ordering::Release);
                match result {
                    Ok(()) => job.update_status(|status| {
                        status.running = false;
                        status.operation = None;
                        status.current = None;
                    }),
                    Err(error) => {
                        tracing::warn!("organize rollback: {error}");
                        job.update_status(|status| {
                            status.running = false;
                            status.operation = None;
                            status.current = None;
                            status.errors += 1;
                            status.last_error = Some(error.to_string());
                        });
                    }
                }
                job.refresh_journals();
            });

        if let Err(error) = spawned {
            for saved in &previous {
                let _ = write_journal(&self.journal_dir, saved);
            }
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.last_error = Some(error.to_string());
            });
            return Err(error.into());
        }
        Ok(true)
    }
}

fn note_progress(job: Option<&OrganizeJob>, current: Option<String>, done: usize, moved: usize) {
    if let Some(job) = job {
        job.update_status(|status| {
            status.current = current;
            status.done = done;
            status.moved = moved;
        });
    }
}

fn files_identical(left: &Path, right: &Path) -> Result<bool> {
    let left_meta = fs::metadata(left)
        .map_err(|error| Error::Other(format!("读取文件元数据失败 {}: {error}", left.display())))?;
    let right_meta = fs::metadata(right).map_err(|error| {
        Error::Other(format!("读取文件元数据失败 {}: {error}", right.display()))
    })?;
    if left_meta.len() != right_meta.len() {
        return Ok(false);
    }
    let mut left_file = fs::File::open(left)
        .map_err(|error| Error::Other(format!("打开文件失败 {}: {error}", left.display())))?;
    let mut right_file = fs::File::open(right)
        .map_err(|error| Error::Other(format!("打开文件失败 {}: {error}", right.display())))?;
    let mut left_buf = [0u8; 64 * 1024];
    let mut right_buf = [0u8; 64 * 1024];
    loop {
        let left_read = left_file
            .read(&mut left_buf)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", left.display())))?;
        let right_read = right_file
            .read(&mut right_buf)
            .map_err(|error| Error::Other(format!("读取文件失败 {}: {error}", right.display())))?;
        if left_read != right_read {
            return Ok(false);
        }
        if left_read == 0 {
            return Ok(true);
        }
        if left_buf[..left_read] != right_buf[..right_read] {
            return Ok(false);
        }
    }
}

fn dirs_identical(left: &Path, right: &Path) -> Result<bool> {
    let read_names = |directory: &Path| -> Result<Vec<(std::ffi::OsString, PathBuf)>> {
        let entries = fs::read_dir(directory).map_err(|error| {
            Error::Other(format!("读取目录失败 {}: {error}", directory.display()))
        })?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                Error::Other(format!("读取目录项失败 {}: {error}", directory.display()))
            })?;
            names.push((entry.file_name(), entry.path()));
        }
        names.sort_by(|left, right| left.0.cmp(&right.0));
        Ok(names)
    };
    let left_entries = read_names(left)?;
    let right_entries = read_names(right)?;
    if left_entries.len() != right_entries.len() {
        return Ok(false);
    }
    for ((left_name, left_path), (right_name, right_path)) in
        left_entries.iter().zip(right_entries.iter())
    {
        if left_name != right_name || !paths_identical(left_path, right_path)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn paths_identical(left: &Path, right: &Path) -> Result<bool> {
    let left_meta = fs::symlink_metadata(left)
        .map_err(|error| Error::Other(format!("读取路径失败 {}: {error}", left.display())))?;
    let right_meta = fs::symlink_metadata(right)
        .map_err(|error| Error::Other(format!("读取路径失败 {}: {error}", right.display())))?;
    if left_meta.file_type().is_symlink() || right_meta.file_type().is_symlink() {
        if !(left_meta.file_type().is_symlink() && right_meta.file_type().is_symlink()) {
            return Ok(false);
        }
        let left_link = fs::read_link(left).map_err(|error| {
            Error::Other(format!("读取符号链接失败 {}: {error}", left.display()))
        })?;
        let right_link = fs::read_link(right).map_err(|error| {
            Error::Other(format!("读取符号链接失败 {}: {error}", right.display()))
        })?;
        return Ok(left_link == right_link);
    }
    if left_meta.is_dir() && right_meta.is_dir() {
        dirs_identical(left, right)
    } else if left_meta.is_file() && right_meta.is_file() {
        files_identical(left, right)
    } else {
        Ok(false)
    }
}

fn restore_files(
    journal: &OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let mut restored = 0usize;
    let mut warnings = Vec::new();
    let total = journal.files.len();
    for (index, file) in journal.files.iter().rev().enumerate() {
        let source = Path::new(&file.source);
        let target = Path::new(&file.target);
        let source_exists = path_exists(source);
        let target_exists = path_exists(target);
        note_progress(job, Some(file.target.clone()), index, restored);
        if file.copy {
            if target_exists {
                if target.is_dir() {
                    return Err(Error::Other(format!(
                        "回滚失败：共享封面目标不是文件：{}",
                        target.display()
                    )));
                }
                let matches = match &file.content_hash {
                    Some(expected) => file_content_hash(target).is_ok_and(|hash| hash == *expected),
                    None if source_exists => files_identical(source, target).unwrap_or(false),
                    None => false,
                };
                if matches {
                    remove_path(target)?;
                    sync_parent_dir(target);
                    restored += 1;
                } else {
                    warnings.push(format!(
                        "回滚：共享封面副本已被修改，保留：{}",
                        target.display()
                    ));
                }
            } else if !source_exists {
                warnings.push(format!("回滚：共享封面副本已丢失：{}", target.display()));
            }
            note_progress(job, Some(file.target.clone()), index + 1, restored);
            continue;
        }
        if target_exists && !source_exists {
            move_file(target, source)?;
            restored += 1;
        } else if source_exists && !target_exists {
            // Already restored (for example retrying after a partial failure).
        } else if source_exists && target_exists {
            if paths_identical(source, target)? {
                // Cross-device move interrupted after the target was complete.
                // The source is the original, so removing the duplicate target
                // restores the pre-apply state without touching the source.
                remove_path(target)?;
                sync_parent_dir(target);
                restored += 1;
            } else {
                return Err(Error::Other(format!(
                    "回滚冲突：源和目标同时存在且内容不同：{} / {}",
                    source.display(),
                    target.display()
                )));
            }
        } else {
            return Err(Error::Other(format!(
                "回滚失败：文件缺失：{} / {}",
                source.display(),
                target.display()
            )));
        }
        note_progress(job, Some(file.target.clone()), index + 1, restored);
    }
    note_progress(job, None, total, restored);
    Ok((restored, warnings))
}

fn inverse_moves(db: &Db, journal: &OrganizeJournal) -> Result<Vec<TrackPathMove>> {
    let mut inverse = Vec::new();
    for path_move in &journal.tracks {
        if path_move.old_path == path_move.new_path {
            if !db.has_track_path(&path_move.new_path)? {
                return Err(Error::Other(format!(
                    "回滚失败：找不到曲目路径：{}",
                    path_move.new_path
                )));
            }
            let unchanged = path_move.old_album == path_move.new_album
                && path_move.old_cover == path_move.new_cover;
            if !unchanged {
                inverse.push(TrackPathMove {
                    old_path: path_move.old_path.clone(),
                    new_path: path_move.new_path.clone(),
                    old_media: path_move.new_media.clone(),
                    new_media: path_move.old_media.clone(),
                    old_album: path_move.new_album.clone(),
                    new_album: path_move.old_album.clone(),
                    old_cover: path_move.new_cover.clone(),
                    new_cover: path_move.old_cover.clone(),
                    reset_album_aggregates: path_move.reset_album_aggregates,
                });
            }
            continue;
        }
        let new_exists = db.has_track_path(&path_move.new_path)?;
        let old_exists = db.has_track_path(&path_move.old_path)?;
        match (new_exists, old_exists) {
            (true, false) => inverse.push(TrackPathMove {
                old_path: path_move.new_path.clone(),
                new_path: path_move.old_path.clone(),
                old_media: path_move.new_media.clone(),
                new_media: path_move.old_media.clone(),
                old_album: path_move.new_album.clone(),
                new_album: path_move.old_album.clone(),
                old_cover: path_move.new_cover.clone(),
                new_cover: path_move.old_cover.clone(),
                reset_album_aggregates: path_move.reset_album_aggregates,
            }),
            (false, true) => {}
            (true, true) => {
                return Err(Error::Other(format!(
                    "回滚冲突：新旧曲目路径同时存在：{} / {}",
                    path_move.old_path, path_move.new_path
                )));
            }
            (false, false) => {
                return Err(Error::Other(format!(
                    "回滚失败：找不到曲目路径：{} / {}",
                    path_move.old_path, path_move.new_path
                )));
            }
        }
    }
    Ok(inverse)
}

fn rewrite_player_paths(player: &Player, journal: &OrganizeJournal, invert: bool) -> Result<usize> {
    let mut path_map = HashMap::new();
    let mut media_map = HashMap::new();
    let mut album_map = HashMap::new();
    let mut cover_map = HashMap::new();
    for path_move in &journal.tracks {
        let (old_path, new_path, album, cover) = if invert {
            (
                path_move.new_path.as_str(),
                path_move.old_path.as_str(),
                path_move.old_album.as_ref(),
                path_move.old_cover.as_ref(),
            )
        } else {
            (
                path_move.old_path.as_str(),
                path_move.new_path.as_str(),
                path_move.new_album.as_ref(),
                path_move.new_cover.as_ref(),
            )
        };
        path_map.insert(old_path.to_string(), new_path.to_string());
        if let Some(album) = album {
            album_map.insert(old_path.to_string(), album.clone());
        }
        if let Some(cover) = cover {
            cover_map.insert(old_path.to_string(), cover.clone());
        }
        if let (Some(old), Some(new)) = (&path_move.old_media, &path_move.new_media) {
            if invert {
                media_map.insert(new.clone(), old.clone());
            } else {
                media_map.insert(old.clone(), new.clone());
            }
        }
    }
    for (old, new) in journal.audio_moves() {
        if invert {
            path_map.entry(new.clone()).or_insert(old.clone());
            media_map.insert(new, old);
        } else {
            path_map.entry(old.clone()).or_insert(new.clone());
            media_map.insert(old, new);
        }
    }
    if path_map.is_empty() {
        Ok(0)
    } else {
        player.relocate_paths(&path_map, &media_map, &album_map, &cover_map)
    }
}

fn inverse_audio_moves(journal: &OrganizeJournal) -> Vec<(String, String)> {
    journal
        .audio_moves()
        .into_iter()
        .map(|(old, new)| (new, old))
        .collect()
}

fn db_apply_journal(db: &Db, journal: &OrganizeJournal) -> Result<Vec<String>> {
    if journal.albums.is_empty() {
        let (_, warnings) = db.relocate_paths(
            &journal.tracks,
            &journal.audio_moves(),
            &journal.album_deletes,
            false,
        )?;
        Ok(warnings)
    } else {
        let (_, warnings) = db.relocate_album_paths(
            &journal.tracks,
            &journal.albums,
            &journal.album_deletes,
            false,
        )?;
        Ok(warnings)
    }
}

fn db_restore_journal(db: &Db, journal: &OrganizeJournal) -> Result<Vec<String>> {
    let inverse = inverse_moves(db, journal)?;
    if journal.albums.is_empty() {
        if !inverse.is_empty() || !journal.album_deletes.is_empty() {
            let (_, warnings) = db.relocate_paths(
                &inverse,
                &inverse_audio_moves(journal),
                &journal.album_deletes,
                true,
            )?;
            return Ok(warnings);
        }
        Ok(Vec::new())
    } else {
        let (_, warnings) =
            db.relocate_album_paths(&inverse, &journal.albums, &journal.album_deletes, true)?;
        Ok(warnings)
    }
}

#[derive(Clone)]
struct TagApplyTask {
    index: usize,
    path: PathBuf,
    format: String,
    old_album: Option<String>,
    new_album: String,
    before_hash: String,
}

fn apply_one_tag(journal_id: &str, task: &TagApplyTask) -> Result<(String, String)> {
    let path = &task.path;
    if !path.is_file() {
        return Err(Error::Other(format!(
            "写入专辑标签失败（{}）：目标音频文件不存在",
            path.display()
        )));
    }
    let current_hash = crate::metadata::util::hash_file(path).map_err(|error| {
        Error::Other(format!(
            "计算标签写入前哈希失败（{}）：{error}",
            path.display()
        ))
    })?;
    if !task.before_hash.is_empty() && current_hash != task.before_hash {
        return Err(Error::Other(format!(
            "写入专辑标签前校验失败（{}）：当前哈希 {current_hash} 与计划 {} 不一致",
            path.display(),
            task.before_hash
        )));
    }
    let proof = crate::metadata::probe::probe_file(path).map_err(|error| {
        Error::Other(format!(
            "读取待写专辑标签失败（{}）：{error}",
            path.display()
        ))
    })?;
    if proof.tags.album.as_deref() != task.old_album.as_deref() {
        return Err(Error::Other(format!(
            "写入专辑标签前检查失败（{}）：当前 Album {:?} 与计划旧值 {:?} 不一致",
            path.display(),
            proof.tags.album,
            task.old_album
        )));
    }
    let temp = tag_temp_path(path, journal_id, task.index);
    let prepared = match crate::metadata::write::rewrite_album_tag(
        path,
        &temp,
        &task.format,
        Some(&task.new_album),
    ) {
        Ok(prepared) => prepared,
        Err(error) => {
            let _ = fs::remove_file(&temp);
            return Err(Error::Other(format!(
                "写入专辑标签失败（{}，目标“{}”）：{error}",
                path.display(),
                task.new_album
            )));
        }
    };
    if let Err(error) = crate::metadata::util::replace_file(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(Error::Other(format!(
            "替换音频标签文件失败（{}）：{error}",
            path.display()
        )));
    }
    if let Some(parent) = path.parent() {
        let _ = crate::metadata::util::fsync_dir(parent);
    }
    let after = crate::metadata::probe::probe_file(path).map_err(|error| {
        Error::Other(format!(
            "写后读回专辑标签失败（{}）：{error}",
            path.display()
        ))
    })?;
    if after.tags.album.as_deref() != Some(task.new_album.as_str()) {
        return Err(Error::Other(format!(
            "写后读回专辑标签不一致（{}）：当前 {:?}，期望 {:?}",
            path.display(),
            after.tags.album,
            Some(&task.new_album)
        )));
    }
    Ok((current_hash, prepared.hash))
}

fn apply_tags(saved: &mut OrganizeJournal, journal_dir: &Path) -> Result<()> {
    let tasks: Vec<TagApplyTask> = saved
        .tags
        .iter()
        .enumerate()
        .filter(|(_, tag)| tag.state == "planned")
        .map(|(index, tag)| TagApplyTask {
            index,
            path: PathBuf::from(&tag.path),
            format: tag.format.clone(),
            old_album: tag.old_album.clone(),
            new_album: tag.new_album.clone(),
            before_hash: tag.before_hash.clone(),
        })
        .collect();
    if tasks.is_empty() {
        return Ok(());
    }
    // Tag rewrites copy and re-hash whole audio files. Run a bounded number
    // in parallel like the planning probes, then checkpoint the journal once
    // for the batch.
    let journal_id = saved.id.clone();
    let results = parallel_map_with(&tasks, 8, |task| apply_one_tag(&journal_id, task));
    let mut first_error: Option<Error> = None;
    for (task, result) in tasks.iter().zip(results) {
        match result {
            Ok((before_hash, after_hash)) => {
                saved.tags[task.index].before_hash = before_hash;
                saved.tags[task.index].after_hash = Some(after_hash);
                saved.tags[task.index].state = "written".into();
                saved.tags[task.index].error = None;
            }
            Err(error) => {
                saved.tags[task.index].error = Some(error.to_string());
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if let Some(error) = first_error {
        return Err(error);
    }
    saved.updated_at = now_secs();
    write_journal(journal_dir, saved)?;
    Ok(())
}

fn restore_tags(
    journal: &mut OrganizeJournal,
    _job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let mut restored = 0usize;
    let warnings = Vec::new();
    let journal_id = journal.id.clone();
    for index in (0..journal.tags.len()).rev() {
        let tag = journal.tags[index].clone();
        if tag.state == "restored" {
            continue;
        }
        let target = PathBuf::from(&tag.path);
        let source = PathBuf::from(&tag.source_path);
        let path = if target.is_file() {
            target
        } else if source.is_file() {
            source
        } else {
            return Err(Error::Other(format!(
                "回滚专辑标签失败（{}）：目标与源文件都不存在",
                tag.path
            )));
        };
        let proof = crate::metadata::probe::probe_file(&path).map_err(|error| {
            Error::Other(format!(
                "回滚读取专辑标签失败（{}）：{error}",
                path.display()
            ))
        })?;
        let current_album = proof.tags.album.clone();
        if current_album.as_deref() == tag.old_album.as_deref() {
            journal.tags[index].state = "restored".into();
            restored += 1;
            continue;
        }
        let current_hash = crate::metadata::util::hash_file(&path).ok();
        let safe_to_revert = if tag.state == "written" {
            tag.after_hash
                .as_deref()
                .is_some_and(|after| current_hash.as_deref() == Some(after))
        } else {
            // Crashed after replacing the file but before the journal checkpoint:
            // no after_hash was persisted, so require changed hash + new album.
            current_hash.as_deref() != Some(tag.before_hash.as_str())
                && current_album.as_deref() == Some(tag.new_album.as_str())
        };
        if !safe_to_revert {
            return Err(Error::Other(format!(
                "回滚专辑标签冲突（{}）：当前 Album {:?} / 哈希 {:?} 不是本次写入后的状态，保留当前文件",
                path.display(),
                current_album,
                current_hash
            )));
        }
        let temp = tag_temp_path(&path, &journal_id, index);
        let prepared = match crate::metadata::write::rewrite_album_tag(
            &path,
            &temp,
            &tag.format,
            tag.old_album.as_deref(),
        ) {
            Ok(prepared) => prepared,
            Err(error) => {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "回滚重写专辑标签失败（{}，恢复为 {:?}）：{error}",
                    path.display(),
                    tag.old_album
                )));
            }
        };
        if let Err(error) = crate::metadata::util::replace_file(&temp, &path) {
            let _ = fs::remove_file(&temp);
            return Err(Error::Other(format!(
                "回滚替换音频标签文件失败（{}）：{error}",
                path.display()
            )));
        }
        if let Some(parent) = path.parent() {
            let _ = crate::metadata::util::fsync_dir(parent);
        }
        let after = crate::metadata::probe::probe_file(&path).map_err(|error| {
            Error::Other(format!(
                "回滚后读回专辑标签失败（{}）：{error}",
                path.display()
            ))
        })?;
        if after.tags.album.as_deref() != tag.old_album.as_deref() {
            return Err(Error::Other(format!(
                "回滚后专辑标签校验失败（{}）：当前 {:?}，期望 {:?}",
                path.display(),
                after.tags.album,
                tag.old_album
            )));
        }
        let _ = prepared;
        journal.tags[index].state = "restored".into();
        journal.tags[index].error = None;
        restored += 1;
    }
    Ok((restored, warnings))
}

fn restore_files_and_tags(
    journal: &mut OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<(usize, Vec<String>)> {
    let (_, mut warnings) = restore_tags(journal, job)?;
    let (restored, file_warnings) = restore_files(journal, job)?;
    warnings.extend(file_warnings);
    for directory in &journal.rollback_cleanup_dirs {
        let path = Path::new(directory);
        if path.is_dir() {
            let _ = remove_empty_dir_tree(path);
        }
    }
    Ok((restored, warnings))
}

fn run_apply(
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    journal: &OrganizeJournal,
) -> Result<()> {
    let mut saved = journal.clone();
    let job = None::<&OrganizeJob>;

    if let Some(player) = player
        && player.state().status != PlaybackStatus::Stopped
    {
        let error = Error::Other("请先停止移动播放中的文件".into());
        saved.error = Some(error.to_string());
        let _ = write_journal(journal_dir, &saved);
        return Err(error);
    }

    // Stage 1: move physical files (audio + companions).
    let mut done = 0usize;
    for file in &journal.files {
        note_progress(job, Some(file.source.clone()), done, done);
        let file_result = if file.copy {
            copy_file(Path::new(&file.source), Path::new(&file.target))
        } else {
            move_file(Path::new(&file.source), Path::new(&file.target))
        };
        if let Err(error) = file_result {
            let restore = restore_files_and_tags(&mut saved, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if let Ok((_, warnings)) = &restore {
                saved.warnings.extend(warnings.iter().cloned());
                saved.state = "rolled_back".into();
            }
            let _ = write_journal(journal_dir, &saved);
            return match restore {
                Ok(_) => Err(error),
                Err(restore_error) => Err(Error::Other(format!(
                    "{error}; 恢复文件失败：{restore_error}"
                ))),
            };
        }
        done += 1;
        note_progress(job, Some(file.target.clone()), done, done);
    }
    note_progress(job, None, journal.files.len(), done);

    saved.phase = Some("files_moved".into());
    for file in &mut saved.files {
        file.state = "moved".into();
    }
    saved.updated_at = now_secs();
    if let Err(error) = write_journal(journal_dir, &saved) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件失败：{restore_error}"
            ))),
        };
    }

    // Stage 1b: write the real embedded Album tag `(Instrumental)` for
    // instrumental splits/renames. Runs after the move so the target path is
    // authoritative and before the DB transaction so tag failure can roll
    // back both files and journal state cleanly.
    if let Err(error) = apply_tags(&mut saved, journal_dir) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件/标签失败：{restore_error}"
            ))),
        };
    }
    let tag_paths: Vec<String> = saved.tags.iter().map(|tag| tag.path.clone()).collect();
    let _ = db.delete_organize_probe_cache_paths(&tag_paths);
    saved.phase = Some("tags_written".into());
    saved.updated_at = now_secs();
    if let Err(error) = write_journal(journal_dir, &saved) {
        let restore = restore_files_and_tags(&mut saved, job);
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &restore {
            saved.warnings.extend(warnings.iter().cloned());
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        return match restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件/标签失败：{restore_error}"
            ))),
        };
    }

    // Stage 2: update all DB path references atomically.
    match db_apply_journal(db, journal) {
        Ok(warnings) => {
            for warning in &warnings {
                tracing::warn!("organize apply {}: {warning}", journal.id);
            }
            saved.warnings.extend(warnings);
            saved.phase = Some("db_applied".into());
            saved.updated_at = now_secs();
            write_journal(journal_dir, &saved)?;
        }
        Err(error) => {
            let restore = restore_files_and_tags(&mut saved, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if let Ok((_, warnings)) = &restore {
                saved.warnings.extend(warnings.iter().cloned());
                saved.state = "rolled_back".into();
            }
            let _ = write_journal(journal_dir, &saved);
            return match restore {
                Ok(_) => Err(error),
                Err(restore_error) => Err(Error::Other(format!(
                    "{error}; 恢复文件失败：{restore_error}"
                ))),
            };
        }
    }

    // Stage 3: rewrite the stopped player's queue/current track paths.
    let player_result = match player {
        Some(player) => rewrite_player_paths(player, journal, false),
        None => Ok(0),
    };
    if let Err(error) = player_result {
        let db_restore = db_restore_journal(db, journal).map(|_| ());
        let tag_restore = restore_tags(&mut saved, job);
        let file_restore = restore_files(&saved, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if let Ok((_, warnings)) = &file_restore {
            saved.warnings.extend(warnings.iter().cloned());
        }
        if db_restore.is_ok() && tag_restore.is_ok() && file_restore.is_ok() {
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        if let Err(restore_error) = db_restore {
            return Err(Error::Other(format!(
                "{error}; 恢复数据库失败：{restore_error}"
            )));
        }
        if let Err(restore_error) = tag_restore {
            return Err(Error::Other(format!(
                "{error}; 恢复标签失败：{restore_error}"
            )));
        }
        return match file_restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件失败：{restore_error}"
            ))),
        };
    }
    saved.phase = Some("player_synced".into());
    saved.updated_at = now_secs();
    write_journal(journal_dir, &saved)?;

    for directory in &journal.cleanup_dirs {
        let path = Path::new(directory);
        if path.is_dir() && !remove_empty_dir_tree(path) && path.is_dir() {
            saved
                .warnings
                .push(format!("源目录未清空，已保留：{}", path.display()));
        }
    }

    saved.state = "applied".into();
    saved.phase = Some("applied".into());
    saved.updated_at = now_secs();
    saved.error = None;
    write_journal(journal_dir, &saved)?;
    Ok(())
}

fn run_apply_batches(
    job: &Arc<OrganizeJob>,
    db: &Db,
    player: Option<&Player>,
    journal_dir: &Path,
    journals: &[OrganizeJournal],
) -> Result<()> {
    for journal in journals {
        if let Err(error) = run_apply(db, player, journal_dir, journal) {
            let mut rollback_errors = Vec::new();
            for candidate in journals.iter().rev() {
                let path = journal_path(journal_dir, &candidate.id);
                let Ok(current) = load_journal(&path) else {
                    continue;
                };
                if matches!(
                    current.state.as_str(),
                    "applied" | "applying" | "rolling_back"
                ) && let Err(rollback_error) =
                    run_rollback(db, player, &path, &current, Some(job))
                {
                    rollback_errors.push(format!("{}: {rollback_error}", candidate.id));
                }
            }
            if rollback_errors.is_empty() {
                return Err(error);
            }
            return Err(Error::Other(format!(
                "{error}；回滚批次失败：{}",
                rollback_errors.join("；")
            )));
        }
    }
    Ok(())
}

fn run_rollback(
    db: &Db,
    player: Option<&Player>,
    journal_path: &Path,
    journal: &OrganizeJournal,
    job: Option<&OrganizeJob>,
) -> Result<()> {
    let mut saved = journal.clone();
    let result = (|| -> Result<()> {
        if let Some(player) = player
            && player.state().status != PlaybackStatus::Stopped
        {
            return Err(Error::Other("请先停止播放再回滚文件移动".into()));
        }

        // Reverse order: revert embedded album tags while files are at their
        // target paths, move files back, then revert DB references and the
        // stopped queue. Every step is idempotent for interrupted rollbacks.
        let (_, mut warnings) = restore_tags(&mut saved, job)?;
        let tag_paths: Vec<String> = saved.tags.iter().map(|tag| tag.path.clone()).collect();
        let _ = db.delete_organize_probe_cache_paths(&tag_paths);
        let (_, file_warnings) = restore_files(&saved, job)?;
        warnings.extend(file_warnings);
        warnings.extend(db_restore_journal(db, &saved)?);
        saved.warnings = warnings;
        if let Some(player) = player {
            rewrite_player_paths(player, journal, true)?;
        }
        for directory in &journal.rollback_cleanup_dirs {
            let path = Path::new(directory);
            if path.is_dir() {
                let _ = remove_empty_dir_tree(path);
            }
        }
        for warning in &saved.warnings {
            tracing::warn!("organize rollback {}: {warning}", journal.id);
        }
        Ok(())
    })();

    saved.updated_at = now_secs();
    match result {
        Ok(()) => {
            saved.state = "rolled_back".into();
            saved.phase = Some("rolled_back".into());
            saved.error = None;
            write_journal(
                journal_path.parent().unwrap_or_else(|| Path::new(".")),
                &saved,
            )?;
            Ok(())
        }
        Err(error) => {
            saved.error = Some(error.to_string());
            let _ = write_journal(
                journal_path.parent().unwrap_or_else(|| Path::new(".")),
                &saved,
            );
            Err(error)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::dto::OrganizeAction;
    use crate::db::Db;
    use crate::model::Track;

    fn temp_root(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "v1vid-organize-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn joined(parts: &[&str]) -> String {
        let mut path = PathBuf::new();
        for part in parts {
            path.push(part);
        }
        path.to_string_lossy().into_owned()
    }

    fn write_test_flac(path: &Path) {
        fs::write(path, include_bytes!("../tests/fixtures/tag_test.flac")).unwrap();
    }

    fn write_test_flac_with_album(path: &Path, album: &str) {
        write_test_flac(path);
        let temp = crate::metadata::util::temp_sibling(path, "organize-test-tag");
        crate::metadata::write::rewrite_album_tag(path, &temp, "flac", Some(album)).unwrap();
        crate::metadata::util::replace_file(&temp, path).unwrap();
    }

    fn write_test_wav(path: &Path) {
        let sample_rate = 8000u32;
        let data_len = sample_rate * 2;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(&(sample_rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2u16.to_le_bytes());
        bytes.extend_from_slice(&16u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        fs::write(path, bytes).unwrap();
    }

    fn add_track(db: &Db, path: &Path, title: &str, media: Option<&Path>) -> Track {
        let meta = fs::metadata(path).unwrap();
        let track = Track {
            path: if let Some(media) = media {
                format!("{}#cue1", media.to_string_lossy())
            } else {
                path.to_string_lossy().into_owned()
            },
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 180_000,
            size: meta.len(),
            mtime: meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_secs() as i64)
                .unwrap_or(0),
            media_path: media.map(|media| media.to_string_lossy().into_owned()),
            ..Track::default()
        };
        db.upsert_track(&track).unwrap();
        track
    }

    fn set_model_class(db: &Db, track: &Track, class: VocalClass) {
        db.set_vocal_model(
            &track.path,
            class,
            0.8,
            "musicnn-mtt-v1",
            track.mtime,
            track.size,
        )
        .unwrap();
    }

    fn journal_from_plan(built: &BuiltPlan, id: &str) -> OrganizeJournal {
        let parts = built_journal_parts(built);
        OrganizeJournal {
            format: JOURNAL_FORMAT.into(),
            version: JOURNAL_VERSION,
            checksum: String::new(),
            id: id.into(),
            operation_id: String::new(),
            batch_index: None,
            batch_total: None,
            created_at: 1,
            updated_at: 1,
            state: "applying".into(),
            phase: Some("prepared".into()),
            files: parts.files,
            tracks: parts.tracks,
            albums: parts.albums,
            album_deletes: parts.album_deletes,
            tags: parts.tags,
            bytes: parts.bytes,
            error: None,
            warnings: Vec::new(),
            cleanup_dirs: parts.cleanup_dirs,
            rollback_cleanup_dirs: parts.rollback_cleanup_dirs,
        }
    }

    fn test_journal(
        id: &str,
        files: Vec<JournalFile>,
        tracks: Vec<TrackPathMove>,
    ) -> OrganizeJournal {
        OrganizeJournal {
            format: JOURNAL_FORMAT.into(),
            version: JOURNAL_VERSION,
            checksum: String::new(),
            id: id.into(),
            operation_id: String::new(),
            batch_index: None,
            batch_total: None,
            created_at: 1,
            updated_at: 1,
            state: "applied".into(),
            phase: Some("applied".into()),
            files,
            tracks,
            albums: Vec::new(),
            album_deletes: Vec::new(),
            tags: Vec::new(),
            bytes: 0,
            error: None,
            warnings: Vec::new(),
            cleanup_dirs: Vec::new(),
            rollback_cleanup_dirs: Vec::new(),
        }
    }

    #[test]
    fn plan_apply_and_rollback_move_plain_files_and_update_paths() {
        let base = temp_root("plain");
        let root = base.join("music");
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let song = album.join("song.flac");
        fs::write(&song, b"audio-one").unwrap();
        fs::write(album.join("song.lrc"), b"[00:01.00]hi\n").unwrap();
        let inst_dir = root.join("Other");
        fs::create_dir_all(&inst_dir).unwrap();
        let inst = inst_dir.join("inst.flac");
        fs::write(&inst, b"audio-two").unwrap();

        let song_track = Track {
            path: song.to_string_lossy().into_owned(),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            size: fs::metadata(&song).unwrap().len(),
            mtime: 1,
            ..Track::default()
        };
        db.upsert_track(&song_track).unwrap();
        set_model_class(&db, &song_track, VocalClass::Vocal);
        let inst_track = Track {
            path: inst.to_string_lossy().into_owned(),
            title: "Inst".into(),
            artist: "Artist".into(),
            album: "Other".into(),
            size: fs::metadata(&inst).unwrap().len(),
            mtime: 1,
            ..Track::default()
        };
        db.upsert_track(&inst_track).unwrap();

        let playlist = db.create_playlist("List").unwrap();
        db.set_playlist_items(
            playlist,
            &[song_track.path.clone(), inst_track.path.clone()],
        )
        .unwrap();

        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_eq!(built.public.summary.movable, 2);
        assert_eq!(built.public.summary.conflicts, 0);
        let song_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == song_track.path)
            .unwrap();
        assert_eq!(song_entry.action, OrganizeAction::Move);
        assert_eq!(song_entry.category, CATEGORY_VOCAL);
        assert_eq!(
            song_entry.target,
            root.join("人声")
                .join("Album")
                .join("song.flac")
                .to_string_lossy()
        );
        assert_eq!(song_entry.companions.len(), 1);
        let inst_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == inst_track.path)
            .unwrap();
        assert_eq!(inst_entry.category, CATEGORY_UNKNOWN);

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "apply-1");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        let song_target = root.join("人声").join("Album").join("song.flac");
        assert!(song_target.is_file());
        assert!(!song.exists());
        assert!(root.join("人声").join("Album").join("song.lrc").is_file());
        assert!(!album.join("song.lrc").exists());
        let inst_target = root.join("未判定").join("Other").join("inst.flac");
        assert!(inst_target.is_file());
        assert!(!inst.exists());

        assert!(db.get_track_by_path(&song_track.path).unwrap().is_none());
        let moved = db
            .get_track_by_path(&song_target.to_string_lossy())
            .unwrap()
            .expect("moved track row");
        assert_eq!(moved.title, "Song");
        let vocal = db.vocal_snapshot().unwrap();
        assert!(vocal.entries.iter().any(|entry| {
            entry.path == song_target.to_string_lossy() && entry.class == VocalClass::Vocal
        }));
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            [
                song_target.to_string_lossy().as_ref(),
                inst_target.to_string_lossy().as_ref()
            ]
        );

        let delta = db.library_sync(1).unwrap();
        assert!(delta.removed.contains(&song_track.path));
        assert!(delta.removed.contains(&inst_track.path));
        let new_paths: Vec<&str> = delta.snapshot.rows().map(|row| row.path()).collect();
        assert!(new_paths.contains(&song_target.to_string_lossy().as_ref()));

        let journal_path = journal_path(&journal_dir, "apply-1");
        let applied = load_journal(&journal_path).unwrap();
        assert_eq!(applied.state, "applied");
        let (last, rollback) = journal_summaries(&journal_dir);
        assert_eq!(
            last.as_ref().map(|summary| summary.state.as_str()),
            Some("applied")
        );
        assert_eq!(
            rollback.as_ref().map(|summary| summary.id.as_str()),
            Some("apply-1")
        );
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(song.is_file());
        assert!(!song_target.exists());
        assert!(album.join("song.lrc").is_file());
        assert!(inst.is_file());
        assert!(!inst_target.exists());
        assert!(db.get_track_by_path(&song_track.path).unwrap().is_some());
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, [song_track.path.as_str(), inst_track.path.as_str()]);
        let rolled = load_journal(&journal_path).unwrap();
        assert_eq!(rolled.state, "rolled_back");
        let (last, rollback) = journal_summaries(&journal_dir);
        assert_eq!(
            last.as_ref().map(|summary| summary.state.as_str()),
            Some("rolled_back")
        );
        assert!(rollback.is_none());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cue_media_moves_as_a_group_with_its_sheet_and_spans() {
        let base = temp_root("cue");
        let root = base.join("music");
        fs::create_dir_all(&root).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let media = root.join("album.wv");
        fs::write(&media, b"wavpack-data").unwrap();
        fs::write(
            root.join("album.cue"),
            "FILE \"album.wv\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
        )
        .unwrap();
        fs::write(root.join("album.lrc"), b"[00:01.00]hi\n").unwrap();
        let meta = fs::metadata(&media).unwrap();
        let media_text = media.to_string_lossy().into_owned();
        let mut spans = Vec::new();
        for (index, title) in ["One", "Two"].into_iter().enumerate() {
            let track = Track {
                path: format!("{media_text}#cue{}", index + 1),
                title: title.into(),
                artist: "Artist".into(),
                album: "Album".into(),
                duration_ms: 60_000,
                size: meta.len(),
                mtime: 1,
                media_path: Some(media_text.clone()),
                cue_start_ms: Some(index as u64 * 60_000),
                cue_end_ms: Some((index as u64 + 1) * 60_000),
                ..Track::default()
            };
            db.upsert_track(&track).unwrap();
            set_model_class(&db, &track, VocalClass::Vocal);
            spans.push(track);
        }

        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_eq!(built.public.summary.movable, 1);
        let entry = &built.public.entries[0];
        assert_eq!(entry.action, OrganizeAction::Move);
        assert_eq!(entry.tracks, 2);
        assert_eq!(entry.companions.len(), 2);
        assert_eq!(
            entry.target,
            root.join("人声").join("album.wv").to_string_lossy()
        );

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "cue-1");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        assert!(root.join("人声").join("album.wv").is_file());
        assert!(root.join("人声").join("album.cue").is_file());
        assert!(root.join("人声").join("album.lrc").is_file());
        assert!(!media.exists());
        let new_media = root
            .join("人声")
            .join("album.wv")
            .to_string_lossy()
            .into_owned();
        assert!(db.get_track_by_path(&spans[0].path).unwrap().is_none());
        let new_span = db
            .get_track_by_path(&format!("{new_media}#cue1"))
            .unwrap()
            .expect("moved span row");
        assert_eq!(new_span.media_path.as_deref(), Some(new_media.as_str()));
        assert_eq!(new_span.cue_start_ms, Some(0));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn metadata_change_does_not_invalidate_classification_and_active_playback_skips() {
        let base = temp_root("skip");
        let root = base.join("music");
        fs::create_dir_all(&root).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let file = root.join("song.flac");
        fs::write(&file, b"audio").unwrap();
        let track = add_track(&db, &file, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        // Metadata/tag rewrite changes file size/mtime, not the classification.
        let mut rewritten = track.clone();
        rewritten.mtime = track.mtime + 1;
        rewritten.size = track.size + 128;
        db.upsert_track(&rewritten).unwrap();

        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_eq!(built.public.summary.movable, 1);
        assert_eq!(built.public.entries[0].action, OrganizeAction::Move);
        assert_eq!(built.public.entries[0].class, Some(VocalClass::Vocal));

        let active = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Playing,
            Some(&track),
        )
        .unwrap();
        assert!(active.public.entries[0].action == OrganizeAction::Skip);

        // Mixed CUE classifications skip the whole media.
        let media = root.join("album.wv");
        fs::write(&media, b"audio").unwrap();
        fs::write(
            root.join("album.cue"),
            "FILE \"album.wv\" WAVE\n  TRACK 01 AUDIO\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    INDEX 01 01:00:00\n",
        )
        .unwrap();
        let media_text = media.to_string_lossy().into_owned();
        let mut cue_tracks = Vec::new();
        for (index, class) in [VocalClass::Vocal, VocalClass::Instrumental]
            .into_iter()
            .enumerate()
        {
            let cue_track = Track {
                path: format!("{media_text}#cue{}", index + 1),
                size: fs::metadata(&media).unwrap().len(),
                mtime: 1,
                media_path: Some(media_text.clone()),
                ..Track::default()
            };
            db.upsert_track(&cue_track).unwrap();
            set_model_class(&db, &cue_track, class);
            cue_tracks.push(cue_track);
        }
        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        let cue_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == media_text)
            .unwrap();
        assert_eq!(cue_entry.action, OrganizeAction::Skip);
        assert!(cue_entry.reason.as_deref().unwrap().contains("不一致"));
        assert!(
            built.moves.iter().all(|planned| planned
                .files
                .iter()
                .all(|file| !file.source.to_string_lossy().contains("album.wv"))),
            "mixed CUE media must not be moved: {:?}",
            built.moves
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn target_conflicts_block_apply_until_plan_is_clean() {
        let base = temp_root("conflict");
        let root = base.join("music");
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let source = album.join("song.flac");
        fs::write(&source, b"audio").unwrap();
        let track = add_track(&db, &source, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let target_dir = root.join("人声").join("Album");
        fs::create_dir_all(&target_dir).unwrap();
        fs::write(target_dir.join("song.flac"), b"existing").unwrap();

        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_eq!(built.public.summary.conflicts, 1);
        assert_eq!(built.public.entries[0].action, OrganizeAction::Conflict);
        assert!(
            built.public.entries[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("目标已存在")
        );
        assert!(built.moves.is_empty());

        let _ = fs::remove_dir_all(&base);
    }

    fn build_album_plan_for(db: &Db, root: &Path) -> BuiltPlan {
        build_plan_mode(
            db,
            std::slice::from_ref(&root.to_path_buf()),
            PlaybackStatus::Stopped,
            None,
            OrganizeMode::Album,
        )
        .unwrap()
    }

    #[test]
    fn verified_background_apply_checks_token_and_runs_off_request_thread() {
        let base = temp_root("verify-apply");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let built = build_album_plan_for(&db, &root);
        let token = built.public.token.clone();
        let journal_dir = base.join("journals");
        let make_job = || {
            Arc::new(OrganizeJob {
                running: AtomicBool::new(false),
                planning: AtomicBool::new(false),
                status: Mutex::new(OrganizeStatus::default()),
                plan_result: Mutex::new(None),
                journal_dir: journal_dir.clone(),
            })
        };
        let wait = |job: &Arc<OrganizeJob>| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while job.running() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(!job.running());
        };

        let bad_job = make_job();
        assert!(bad_job.start_apply_verified(
            db.clone(),
            None,
            vec![root.clone()],
            PlaybackStatus::Stopped,
            None,
            vec![OrganizeMode::Album],
            "stale-token".into(),
        ));
        wait(&bad_job);
        let status = bad_job.status();
        assert!(
            status
                .last_error
                .as_deref()
                .unwrap_or_default()
                .contains("移动计划已变化")
        );
        assert!(song.is_file());
        assert!(scan_journals(&journal_dir).is_empty());

        let job = make_job();
        assert!(job.start_apply_verified(
            db.clone(),
            None,
            vec![root.clone()],
            PlaybackStatus::Stopped,
            None,
            vec![OrganizeMode::Album],
            token,
        ));
        wait(&job);
        let status = job.status();
        assert!(status.last_error.is_none(), "{:?}", status.last_error);
        let target = root
            .join("人声")
            .join("Artist")
            .join("Album")
            .join("01.flac");
        assert!(target.is_file());
        assert!(!song.exists());
        let journals = scan_journals(&journal_dir);
        assert_eq!(journals.len(), 1);
        assert_eq!(journals[0].1.state, "applied");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn batched_apply_and_group_rollback_move_and_restore_every_batch() {
        let base = temp_root("batched-apply");
        let root = base.join("music");
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let mut originals = Vec::new();
        for index in 0..4 {
            let album = root.join("Artist").join(format!("Album {index}"));
            fs::create_dir_all(&album).unwrap();
            let song = album.join("01.flac");
            write_test_flac(&song);
            let track = add_track(&db, &song, "Song", None);
            set_model_class(&db, &track, VocalClass::Vocal);
            originals.push((song, track));
        }
        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let job = Arc::new(OrganizeJob {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus::default()),
            plan_result: Mutex::new(None),
            journal_dir: journal_dir.clone(),
        });
        let journals = job
            .prepare_apply_journals_with_limit(built, "op-batch-test", 1)
            .unwrap();
        assert_eq!(journals.len(), 4);
        for (index, journal) in journals.iter().enumerate() {
            assert_eq!(journal.operation_id, "op-batch-test");
            assert_eq!(journal.batch_index, Some(index));
            assert_eq!(journal.batch_total, Some(4));
            assert!(journal.cleanup_dirs.is_empty() || index == 3);
            assert!(journal.rollback_cleanup_dirs.is_empty() || index == 0);
        }
        run_apply_batches(&job, &db, None, &journal_dir, &journals).unwrap();
        let targets: Vec<PathBuf> = originals
            .iter()
            .enumerate()
            .map(|(index, _)| {
                root.join("人声")
                    .join("Artist")
                    .join(format!("Album {index}"))
                    .join("01.flac")
            })
            .collect();
        for target in &targets {
            assert!(target.is_file());
        }
        assert!(
            scan_journals(&journal_dir)
                .iter()
                .all(|(_, journal)| journal.state == "applied")
        );

        assert!(
            job.start_rollback(db.clone(), None, None)
                .expect("start rollback")
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while job.running() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!job.running());
        assert!(
            job.status().last_error.is_none(),
            "{:?}",
            job.status().last_error
        );
        for ((song, _), target) in originals.iter().zip(&targets) {
            assert!(song.is_file());
            assert!(!target.exists());
        }
        assert!(
            scan_journals(&journal_dir)
                .iter()
                .all(|(_, journal)| journal.state == "rolled_back")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn batched_apply_failure_rolls_back_earlier_batches_and_marks_all_journals() {
        let base = temp_root("batched-fail");
        let root = base.join("music");
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let mut songs = Vec::new();
        for (index, class) in [(0, VocalClass::Vocal), (1, VocalClass::Instrumental)] {
            let album = root.join("Artist").join(format!("Album {index}"));
            fs::create_dir_all(&album).unwrap();
            let song = album.join("01.flac");
            write_test_flac(&song);
            let track = add_track(&db, &song, "Song", None);
            set_model_class(&db, &track, class);
            songs.push((song, track));
        }
        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let job = Arc::new(OrganizeJob {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus::default()),
            plan_result: Mutex::new(None),
            journal_dir: journal_dir.clone(),
        });
        let journals = job
            .prepare_apply_journals_with_limit(built, "op-fail-test", 1)
            .unwrap();
        assert_eq!(journals.len(), 2);
        // Block only the second batch's target parent after the journals were
        // prepared; the first batch must be rolled back when batch 2 fails.
        fs::write(root.join("纯音乐"), b"not a directory").unwrap();
        let error = run_apply_batches(&job, &db, None, &journal_dir, &journals).unwrap_err();
        assert!(
            error.to_string().contains("创建目录失败") || error.to_string().contains("移动失败"),
            "{error}"
        );
        assert!(songs[0].0.is_file());
        assert!(songs[1].0.is_file());
        assert!(db.get_track_by_path(&songs[0].1.path).unwrap().is_some());
        assert!(
            scan_journals(&journal_dir)
                .iter()
                .all(|(_, journal)| journal.state == "rolled_back")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn path_limit_check_rejects_overlong_targets() {
        let short = PathBuf::from("music")
            .join("人声")
            .join("Artist")
            .join("Album")
            .join("01.flac");
        assert!(path_within_os_limit(&short));
        let mut long = PathBuf::from("music");
        for _ in 0..3000 {
            long.push("深");
        }
        assert!(!path_within_os_limit(&long));
    }

    #[test]
    fn deep_directory_copy_and_empty_cleanup_use_iterative_walks() {
        let base = temp_root("deep-dir");
        let source = base.join("source");
        let mut deep = source.clone();
        for depth in 0..96 {
            deep = deep.join(format!("d{depth}"));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("file.txt"), b"deep").unwrap();
        let target = base.join("target");
        copy_dir_tree(&source, &target).unwrap();
        let copied = target.join(
            (0..96)
                .map(|depth| format!("d{depth}"))
                .collect::<PathBuf>(),
        );
        assert_eq!(fs::read(copied.join("file.txt")).unwrap(), b"deep");
        assert!(!remove_empty_dir_tree(&target));
        assert!(target.exists());
        fs::remove_file(copied.join("file.txt")).unwrap();
        assert!(remove_empty_dir_tree(&target));
        assert!(!target.exists());
        fs::remove_file(deep.join("file.txt")).unwrap();
        assert!(remove_empty_dir_tree(&source));
        assert!(!source.exists());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn interrupted_multi_batch_operation_recovers_all_batches() {
        let base = temp_root("batched-recover");
        let root = base.join("music");
        let db = Db::open(&base.join("library.db")).unwrap();
        let mut songs = Vec::new();
        for (index, class) in [(0, VocalClass::Vocal), (1, VocalClass::Instrumental)] {
            let album = root.join("Artist").join(format!("Album {index}"));
            fs::create_dir_all(&album).unwrap();
            let song = album.join("01.flac");
            write_test_flac(&song);
            let track = add_track(&db, &song, "Song", None);
            set_model_class(&db, &track, class);
            songs.push(song);
        }
        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let job = Arc::new(OrganizeJob {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus::default()),
            plan_result: Mutex::new(None),
            journal_dir: journal_dir.clone(),
        });
        let journals = job
            .prepare_apply_journals_with_limit(built, "op-recover-test", 1)
            .unwrap();
        assert_eq!(journals.len(), 2);
        // Simulate a crash after batch 1 was applied and before batch 2 ran:
        // both journals still share the operation and batch 2 is applying.
        run_apply(&db, None, &journal_dir, &journals[0]).unwrap();
        assert!(!songs[0].is_file());
        let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
        assert!(errors.is_empty(), "{errors:?}");
        for song in &songs {
            assert!(song.is_file());
        }
        assert!(
            scan_journals(&journal_dir)
                .iter()
                .all(|(_, journal)| journal.state == "rolled_back")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn directory_index_matches_recursive_stats_and_cover_collection() {
        let base = temp_root("dir-index");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let nested_album = album.join("Disc1");
        let mut deep = album.join("assets");
        for depth in 0..64 {
            deep = deep.join(format!("d{depth}"));
        }
        fs::create_dir_all(&nested_album).unwrap();
        fs::create_dir_all(&deep).unwrap();
        fs::write(album.join("01.flac"), b"a").unwrap();
        fs::write(album.join("02.flac"), b"bb").unwrap();
        fs::write(album.join("cover.jpg"), b"cover").unwrap();
        fs::write(album.join("page-01.png"), b"generic-root").unwrap();
        fs::write(deep.join("09.flac"), b"deep-audio").unwrap();
        fs::write(deep.join("back.jpg"), b"deep-cover").unwrap();
        fs::write(nested_album.join("nested-cover.jpg"), b"nested").unwrap();
        let tracks = [
            Track {
                path: album.join("01.flac").to_string_lossy().into_owned(),
                cover_path: Some(album.join("cover.jpg").to_string_lossy().into_owned()),
                ..Track::default()
            },
            Track {
                path: deep.join("09.flac").to_string_lossy().into_owned(),
                ..Track::default()
            },
        ];
        let track_refs: Vec<&Track> = tracks.iter().collect();
        let album_dirs: HashSet<PathBuf> =
            [album.clone(), nested_album.clone()].into_iter().collect();
        let index = DirectoryIndex::build(std::slice::from_ref(&root));
        assert_eq!(index.stats(&album), Some(directory_stats(&album)));
        assert_eq!(
            index.cover_files(&track_refs, &album, &album_dirs),
            Some(collect_album_cover_files(&track_refs, &album, &album_dirs))
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn organize_probe_cache_validates_stamp_and_is_reused() {
        let base = temp_root("probe-cache");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Instrumental);
        let meta = fs::metadata(&song).unwrap();
        let size = meta.len();
        let mtime_ns = file_mtime_ns(&meta);
        let song_text = song.to_string_lossy().into_owned();

        db.store_organize_probe_cache(&[OrganizeProbeRow {
            path: song_text.clone(),
            size,
            mtime_ns,
            format: "flac".into(),
            readable: true,
            album: Some("Cached Album".into()),
        }])
        .unwrap();
        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.album_moves[0].tags[0].old_album.as_deref(),
            Some("Cached Album")
        );

        // Stale stamp must miss the cache and probe the real file (no Album).
        db.store_organize_probe_cache(&[OrganizeProbeRow {
            path: song_text.clone(),
            size,
            mtime_ns: mtime_ns + 1,
            format: "flac".into(),
            readable: true,
            album: Some("Stale Album".into()),
        }])
        .unwrap();
        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.album_moves[0].tags[0].old_album, None);
        let refreshed = db.organize_probe_cache().unwrap();
        assert_eq!(
            refreshed.get(&song_text).map(|row| row.album.as_deref()),
            Some(None)
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn compact_plan_caps_entries_and_keeps_conflicts_and_summary() {
        let entries: Vec<OrganizePlanEntry> = (0..120)
            .map(|index| OrganizePlanEntry {
                source: format!("source-{index}"),
                target: format!("target-{index}"),
                action: if index % 10 == 0 {
                    OrganizeAction::Conflict
                } else if index % 2 == 0 {
                    OrganizeAction::Skip
                } else {
                    OrganizeAction::Move
                },
                class: Some(VocalClass::Vocal),
                category: CATEGORY_VOCAL.into(),
                tracks: 1,
                bytes: 10,
                companions: Vec::new(),
                reason: (index % 10 == 0).then(|| "conflict".into()),
                reason_code: None,
            })
            .collect();
        let plan = OrganizePlan {
            mode: OrganizeMode::Album,
            token: "tok".into(),
            entries,
            entries_total: 120,
            entries_truncated: false,
            summary: OrganizeSummary {
                movable: 54,
                skipped: 54,
                conflicts: 12,
                files: 54,
                tracks: 120,
                bytes: 1200,
            },
            required_bytes: 1200,
            available_bytes: Some(9999),
            space_ok: true,
            space_error: None,
        };
        let compact = compact_plan(plan);
        assert_eq!(compact.token, "tok");
        assert_eq!(compact.entries_total, 120);
        assert!(compact.entries_truncated);
        assert_eq!(compact.entries.len(), PLAN_PREVIEW_LIMIT);
        let conflicts = compact
            .entries
            .iter()
            .filter(|entry| entry.action == OrganizeAction::Conflict)
            .count();
        assert_eq!(conflicts, 12);
        assert_eq!(compact.summary.movable, 54);
    }

    #[test]
    fn background_plan_job_reports_planning_and_returns_compact_result() {
        let base = temp_root("async-plan");
        let root = base.join("music");
        fs::create_dir_all(root.join("Artist").join("Album")).unwrap();
        let song = root.join("Artist").join("Album").join("01.flac");
        write_test_flac(&song);
        let db = Arc::new(Db::open(&base.join("library.db")).unwrap());
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let job = Arc::new(OrganizeJob {
            running: AtomicBool::new(false),
            planning: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus::default()),
            plan_result: Mutex::new(None),
            journal_dir: base.join("journals"),
        });
        assert!(job.start_plan(
            db.clone(),
            vec![root.clone()],
            OrganizeMode::Album,
            PlaybackStatus::Stopped,
            None,
        ));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while job.planning() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!job.planning());
        let status = job.status();
        assert!(!status.planning);
        assert!(status.last_error.is_none(), "{:?}", status.last_error);
        let plan = job.take_plan_result().expect("plan result");
        assert_eq!(plan.mode, OrganizeMode::Album);
        assert_eq!(plan.summary.movable, 1);
        assert_eq!(plan.entries.len(), 1);
        assert_eq!(plan.entries_total, 1);
        assert!(!plan.entries_truncated);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn album_plan_moves_whole_directory_and_rolls_back() {
        let base = temp_root("album-plain");
        let root = base.join("music");
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let song1 = album.join("01.flac");
        let song2 = album.join("02.flac");
        fs::write(&song1, b"audio-one").unwrap();
        fs::write(&song2, b"audio-two").unwrap();
        fs::write(album.join("cover.jpg"), b"cover").unwrap();
        fs::write(album.join("01.lrc"), b"[00:01.00]hi\n").unwrap();

        let track1 = add_track(&db, &song1, "One", None);
        let track2 = add_track(&db, &song2, "Two", None);
        set_model_class(&db, &track1, VocalClass::Vocal);
        set_model_class(&db, &track2, VocalClass::Vocal);
        db.refresh_album_vocal_model().unwrap();
        let album_key = album.to_string_lossy().into_owned();
        let snapshot = db.album_vocal_snapshot().unwrap();
        assert_eq!(snapshot.entries.len(), 1);
        assert_eq!(snapshot.entries[0].class, VocalClass::Vocal);
        assert!(!snapshot.entries[0].needs_review);
        assert!(!snapshot.entries[0].cue);

        let playlist = db.create_playlist("List").unwrap();
        db.set_playlist_items(playlist, &[track1.path.clone(), track2.path.clone()])
            .unwrap();

        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.mode, OrganizeMode::Album);
        assert_eq!(built.public.summary.movable, 1);
        assert_eq!(built.public.summary.conflicts, 0);
        assert_eq!(built.public.entries.len(), 1);
        let entry = &built.public.entries[0];
        assert_eq!(entry.source, album_key);
        assert_eq!(entry.action, OrganizeAction::Move);
        assert_eq!(entry.category, CATEGORY_VOCAL);
        assert_eq!(
            entry.target,
            root.join("人声").join("Album").to_string_lossy()
        );
        assert_eq!(built.album_moves[0].file_count, 4);

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "album-apply-1");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        let target = root.join("人声").join("Album");
        assert!(target.join("01.flac").is_file());
        assert!(target.join("02.flac").is_file());
        assert!(target.join("cover.jpg").is_file());
        assert!(target.join("01.lrc").is_file());
        assert!(!album.exists());

        let moved1 = db
            .get_track_by_path(&target.join("01.flac").to_string_lossy())
            .unwrap()
            .expect("moved track one");
        assert_eq!(moved1.title, "One");
        assert!(
            db.get_track_by_path(&song1.to_string_lossy())
                .unwrap()
                .is_none()
        );
        let snap = db.album_vocal_snapshot().unwrap();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].album_key, target.to_string_lossy(),);
        assert_eq!(snap.entries[0].class, VocalClass::Vocal);
        assert!(
            db.album_vocal_row(&album_key).unwrap().is_none(),
            "old album key row removed"
        );
        assert!(
            db.album_vocal_row(&target.to_string_lossy())
                .unwrap()
                .is_some()
        );
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            [
                target.join("01.flac").to_string_lossy().as_ref(),
                target.join("02.flac").to_string_lossy().as_ref()
            ]
        );

        let journal_path = journal_path(&journal_dir, "album-apply-1");
        let applied = load_journal(&journal_path).unwrap();
        assert_eq!(applied.state, "applied");
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(song1.is_file());
        assert!(song2.is_file());
        assert!(album.join("cover.jpg").is_file());
        assert!(album.join("01.lrc").is_file());
        assert!(!target.exists());
        assert!(
            db.get_track_by_path(&song1.to_string_lossy())
                .unwrap()
                .is_some()
        );
        let snap = db.album_vocal_snapshot().unwrap();
        assert_eq!(snap.entries.len(), 1);
        assert_eq!(snap.entries[0].album_key, album_key);
        assert!(db.album_vocal_row(&album_key).unwrap().is_some());
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, [track1.path.as_str(), track2.path.as_str()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn album_disagreement_and_cue_manual_gate() {
        let base = temp_root("album-gate");
        let root = base.join("music");
        let mixed_album = root.join("Split");
        let cue_album = root.join("CueAlbum");
        fs::create_dir_all(&mixed_album).unwrap();
        fs::create_dir_all(&cue_album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let vocal_song = mixed_album.join("vocal.flac");
        let inst_song = mixed_album.join("inst.flac");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        let vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        let inst_track = add_track(&db, &inst_song, "Inst", None);
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        set_model_class(&db, &inst_track, VocalClass::Instrumental);

        let media = cue_album.join("album.wav");
        write_test_wav(&media);
        fs::write(
            cue_album.join("album.cue"),
            "FILE \"album.wav\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
        )
        .unwrap();
        fs::write(cue_album.join("album.lrc"), b"[00:01.00]hi\n").unwrap();
        let media_text = media.to_string_lossy().into_owned();
        let mut spans = Vec::new();
        for (index, title) in ["One", "Two"].into_iter().enumerate() {
            let span = Track {
                path: format!("{media_text}#cue{}", index + 1),
                title: title.into(),
                artist: "Artist".into(),
                album: "Cue Album".into(),
                duration_ms: 60_000,
                size: fs::metadata(&media).unwrap().len(),
                mtime: 1,
                media_path: Some(media_text.clone()),
                cue_start_ms: Some(index as u64 * 60_000),
                cue_end_ms: Some((index as u64 + 1) * 60_000),
                ..Track::default()
            };
            db.upsert_track(&span).unwrap();
            set_model_class(&db, &span, VocalClass::Vocal);
            spans.push(span);
        }
        let album_key = cue_album.to_string_lossy().into_owned();
        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 2);
        let split_entries: Vec<&OrganizePlanEntry> = built
            .public
            .entries
            .iter()
            .filter(|entry| entry.source == mixed_album.to_string_lossy())
            .collect();
        assert_eq!(split_entries.len(), 2);
        assert!(
            split_entries
                .iter()
                .all(|entry| entry.action == OrganizeAction::Move)
        );
        assert!(
            split_entries
                .iter()
                .any(|entry| entry.target == root.join("人声").join("Split").to_string_lossy())
        );
        assert!(split_entries.iter().any(|entry| {
            entry.target
                == root
                    .join("纯音乐")
                    .join("Split (Instrumental)")
                    .to_string_lossy()
        }));
        let cue_plan_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == album_key)
            .unwrap();
        assert_eq!(cue_plan_entry.action, OrganizeAction::Skip);
        assert_eq!(
            cue_plan_entry.reason_code.as_deref(),
            Some("cue_needs_manual")
        );
        assert!(built.album_moves.is_empty());

        // Per-song manual verdicts clear the CUE gate only when every span is
        // manually judged; conflicting span verdicts keep the album blocked.
        db.set_vocal_manual(&spans[0].path, VocalClass::Vocal)
            .unwrap();
        db.set_vocal_manual(&spans[1].path, VocalClass::Instrumental)
            .unwrap();
        let blocked = build_album_plan_for(&db, &root);
        let blocked_cue = blocked
            .public
            .entries
            .iter()
            .find(|entry| entry.source == album_key)
            .unwrap();
        assert_eq!(blocked_cue.action, OrganizeAction::Skip);
        assert_eq!(blocked_cue.reason_code.as_deref(), Some("mixed"));

        db.set_vocal_manual(&spans[0].path, VocalClass::Instrumental)
            .unwrap();
        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 3);
        let cue_plan_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == album_key)
            .unwrap();
        assert_eq!(cue_plan_entry.action, OrganizeAction::Move);
        assert_eq!(cue_plan_entry.category, CATEGORY_INSTRUMENTAL);
        assert_eq!(
            cue_plan_entry.target,
            root.join("纯音乐")
                .join("CueAlbum (Instrumental)")
                .to_string_lossy()
        );

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "cue-apply-1");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        let target = root.join("纯音乐").join("CueAlbum (Instrumental)");
        assert!(target.join("album.wav").is_file());
        assert!(target.join("album.cue").is_file());
        assert!(target.join("album.lrc").is_file());
        assert!(!cue_album.exists());
        let new_media = target.join("album.wav").to_string_lossy().into_owned();
        let moved_probe = crate::metadata::probe::probe_file(&target.join("album.wav")).unwrap();
        assert_eq!(
            moved_probe.tags.album.as_deref(),
            Some("Cue Album (Instrumental)")
        );
        let new_span = db
            .get_track_by_path(&format!("{new_media}#cue1"))
            .unwrap()
            .expect("moved cue span");
        assert_eq!(new_span.media_path.as_deref(), Some(new_media.as_str()));
        assert_eq!(new_span.album, "Cue Album (Instrumental)");
        let vocal = db.vocal_snapshot().unwrap();
        let moved_vocal = vocal
            .entries
            .iter()
            .find(|entry| entry.path == format!("{new_media}#cue2"))
            .unwrap();
        assert_eq!(moved_vocal.source, VocalSource::Manual);
        assert_eq!(moved_vocal.class, VocalClass::Instrumental);

        let journal_path = journal_path(&journal_dir, "cue-apply-1");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(media.is_file());
        assert!(cue_album.join("album.cue").is_file());
        assert!(!target.exists());
        assert!(
            crate::metadata::probe::probe_file(&media)
                .unwrap()
                .tags
                .album
                .is_none()
        );
        let restored = db.vocal_snapshot().unwrap();
        let restored_span = restored
            .entries
            .iter()
            .find(|entry| entry.path == spans[1].path)
            .unwrap();
        assert_eq!(restored_span.source, VocalSource::Manual);
        assert_eq!(restored_span.class, VocalClass::Instrumental);
        let restored_track = db.get_track_by_path(&spans[1].path).unwrap().unwrap();
        assert_eq!(restored_track.album, "Cue Album");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mixed_album_splits_into_vocal_and_instrumental_albums_with_shared_cover() {
        let base = temp_root("split-album");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let vocal_song = album.join("01 vocal.flac");
        let inst_song = album.join("02 inst.flac");
        let cover = album.join("cover.jpg");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        fs::write(&cover, b"shared-cover").unwrap();
        fs::write(album.join("01 vocal.lrc"), b"[00:01.00]la\n").unwrap();
        fs::write(album.join("02 inst.lrc"), b"[00:02.00]la\n").unwrap();
        let cover_text = cover.to_string_lossy().into_owned();
        let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        vocal_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&vocal_track).unwrap();
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        let mut inst_track = add_track(&db, &inst_song, "Inst", None);
        inst_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&inst_track).unwrap();
        set_model_class(&db, &inst_track, VocalClass::Instrumental);

        let playlist = db.create_playlist("List").unwrap();
        db.set_playlist_items(
            playlist,
            &[vocal_track.path.clone(), inst_track.path.clone()],
        )
        .unwrap();

        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 2);
        assert_eq!(built.public.summary.skipped, 0);
        assert_eq!(built.public.summary.conflicts, 0);
        assert_eq!(built.public.entries.len(), 2);
        assert_eq!(built.moves.len(), 2);
        let vocal_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.category == CATEGORY_VOCAL)
            .unwrap();
        assert_eq!(vocal_entry.action, OrganizeAction::Move);
        assert_eq!(
            vocal_entry.target,
            root.join("人声")
                .join("Artist")
                .join("Album")
                .to_string_lossy()
        );
        let inst_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.category == CATEGORY_INSTRUMENTAL)
            .unwrap();
        assert_eq!(inst_entry.action, OrganizeAction::Move);
        assert_eq!(
            inst_entry.target,
            root.join("纯音乐")
                .join("Artist")
                .join("Album (Instrumental)")
                .to_string_lossy()
        );

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "split-apply-1");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        let vocal_target = root.join("人声").join("Artist").join("Album");
        let inst_target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)");
        assert!(!album.exists());
        assert!(vocal_target.join("01 vocal.flac").is_file());
        assert!(vocal_target.join("01 vocal.lrc").is_file());
        assert_eq!(
            fs::read(vocal_target.join("cover.jpg")).unwrap(),
            b"shared-cover"
        );
        assert!(inst_target.join("02 inst.flac").is_file());
        assert!(inst_target.join("02 inst.lrc").is_file());
        assert_eq!(
            fs::read(inst_target.join("cover.jpg")).unwrap(),
            b"shared-cover"
        );

        let moved_vocal = db
            .get_track_by_path(&vocal_target.join("01 vocal.flac").to_string_lossy())
            .unwrap()
            .expect("vocal track");
        assert_eq!(moved_vocal.album, "Album");
        assert_eq!(
            moved_vocal.cover_path.as_deref(),
            Some(vocal_target.join("cover.jpg").to_string_lossy().as_ref())
        );
        let moved_inst = db
            .get_track_by_path(&inst_target.join("02 inst.flac").to_string_lossy())
            .unwrap()
            .expect("instrumental track");
        assert_eq!(moved_inst.album, "Album (Instrumental)");
        assert_eq!(
            moved_inst.cover_path.as_deref(),
            Some(inst_target.join("cover.jpg").to_string_lossy().as_ref())
        );
        let vocal = db.vocal_snapshot().unwrap();
        assert!(vocal.entries.iter().any(|entry| {
            entry.path == vocal_target.join("01 vocal.flac").to_string_lossy()
                && entry.class == VocalClass::Vocal
        }));
        assert!(vocal.entries.iter().any(|entry| {
            entry.path == inst_target.join("02 inst.flac").to_string_lossy()
                && entry.class == VocalClass::Instrumental
        }));
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(
            paths,
            [
                vocal_target
                    .join("01 vocal.flac")
                    .to_string_lossy()
                    .as_ref(),
                inst_target.join("02 inst.flac").to_string_lossy().as_ref()
            ]
        );

        assert_eq!(
            crate::metadata::probe::probe_file(
                &root
                    .join("纯音乐")
                    .join("Artist")
                    .join("Album (Instrumental)")
                    .join("02 inst.flac")
            )
            .unwrap()
            .tags
            .album
            .as_deref(),
            Some("Album (Instrumental)")
        );
        assert_eq!(
            crate::metadata::probe::probe_file(
                &root
                    .join("人声")
                    .join("Artist")
                    .join("Album")
                    .join("01 vocal.flac")
            )
            .unwrap()
            .tags
            .album
            .as_deref(),
            None
        );
        let journal_path = journal_path(&journal_dir, "split-apply-1");
        let applied = load_journal(&journal_path).unwrap();
        assert_eq!(applied.state, "applied");
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(album.join("01 vocal.flac").is_file());
        assert!(album.join("02 inst.flac").is_file());
        assert!(album.join("01 vocal.lrc").is_file());
        assert!(album.join("02 inst.lrc").is_file());
        assert_eq!(fs::read(album.join("cover.jpg")).unwrap(), b"shared-cover");
        assert!(!vocal_target.exists());
        assert!(!inst_target.exists());
        let restored_vocal = db
            .get_track_by_path(&vocal_track.path)
            .unwrap()
            .expect("restored vocal");
        assert_eq!(restored_vocal.album, "Album");
        assert_eq!(
            restored_vocal.cover_path.as_deref(),
            Some(cover_text.as_str())
        );
        let restored_inst = db
            .get_track_by_path(&inst_track.path)
            .unwrap()
            .expect("restored instrumental");
        assert_eq!(restored_inst.album, "Album");
        assert_eq!(
            restored_inst.cover_path.as_deref(),
            Some(cover_text.as_str())
        );
        assert!(
            crate::metadata::probe::probe_file(&inst_song)
                .unwrap()
                .tags
                .album
                .is_none()
        );
        let items = db.playlist_items(playlist).unwrap();
        let paths: Vec<&str> = items.iter().map(|(path, _)| path.as_str()).collect();
        assert_eq!(paths, [vocal_track.path.as_str(), inst_track.path.as_str()]);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn mixed_album_with_unknown_song_leaves_it_in_place_and_shares_cover() {
        let base = temp_root("split-unknown");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let vocal_song = album.join("01 vocal.flac");
        let inst_song = album.join("02 inst.flac");
        let unknown_song = album.join("03 unknown.flac");
        let cover = album.join("cover.jpg");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        fs::write(&unknown_song, b"unknown").unwrap();
        fs::write(&cover, b"cover").unwrap();
        let cover_text = cover.to_string_lossy().into_owned();
        let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        vocal_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&vocal_track).unwrap();
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        let mut inst_track = add_track(&db, &inst_song, "Inst", None);
        inst_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&inst_track).unwrap();
        set_model_class(&db, &inst_track, VocalClass::Instrumental);
        let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
        unknown_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&unknown_track).unwrap();

        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 2);
        assert_eq!(built.public.summary.skipped, 1);
        let unknown_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.action == OrganizeAction::Skip)
            .unwrap();
        assert_eq!(unknown_entry.reason_code.as_deref(), Some("unknown"));
        assert_eq!(unknown_entry.tracks, 1);

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "split-unknown-apply");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        assert!(album.is_dir());
        assert!(album.join("03 unknown.flac").is_file());
        assert!(album.join("cover.jpg").is_file());
        assert!(!album.join("01 vocal.flac").exists());
        assert!(!album.join("02 inst.flac").exists());
        let vocal_target = root.join("人声").join("Artist").join("Album");
        let inst_target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)");
        assert!(vocal_target.join("01 vocal.flac").is_file());
        assert!(vocal_target.join("cover.jpg").is_file());
        assert!(inst_target.join("02 inst.flac").is_file());
        assert!(inst_target.join("cover.jpg").is_file());
        let unknown = db
            .get_track_by_path(&unknown_track.path)
            .unwrap()
            .expect("unknown track stays");
        assert_eq!(unknown.album, "Album");
        assert_eq!(unknown.cover_path.as_deref(), Some(cover_text.as_str()));
        let inst = db
            .get_track_by_path(&inst_target.join("02 inst.flac").to_string_lossy())
            .unwrap()
            .expect("moved instrumental");
        assert_eq!(inst.album, "Album (Instrumental)");

        assert_eq!(
            crate::metadata::probe::probe_file(&inst_target.join("02 inst.flac"))
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("Album (Instrumental)")
        );
        let journal_path = journal_path(&journal_dir, "split-unknown-apply");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(album.join("01 vocal.flac").is_file());
        assert!(album.join("02 inst.flac").is_file());
        assert!(album.join("03 unknown.flac").is_file());
        assert!(album.join("cover.jpg").is_file());
        assert!(!vocal_target.exists());
        assert!(!inst_target.exists());
        let restored_inst = db
            .get_track_by_path(&inst_track.path)
            .unwrap()
            .expect("restored instrumental");
        assert_eq!(restored_inst.album, "Album");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn manual_vocal_merge_moves_leftover_into_existing_album_and_rolls_back() {
        let base = temp_root("manual-merge-vocal");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let vocal_song = album.join("01 vocal.flac");
        let inst_song = album.join("02 inst.flac");
        let unknown_song = album.join("03 unknown.flac");
        let cover = album.join("cover.jpg");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        write_test_flac(&unknown_song);
        fs::write(&cover, b"cover").unwrap();
        let cover_text = cover.to_string_lossy().into_owned();
        let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        vocal_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&vocal_track).unwrap();
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        let mut inst_track = add_track(&db, &inst_song, "Inst", None);
        inst_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&inst_track).unwrap();
        set_model_class(&db, &inst_track, VocalClass::Instrumental);
        let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
        unknown_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&unknown_track).unwrap();

        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "manual-merge-initial");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        let vocal_target = root.join("人声").join("Artist").join("Album");
        assert!(vocal_target.join("01 vocal.flac").is_file());
        assert!(album.join("03 unknown.flac").is_file());

        db.set_vocal_manual(&unknown_track.path, VocalClass::Vocal)
            .unwrap();
        let full = build_album_plan_for(&db, &root);
        assert_eq!(
            full.public.summary.conflicts, 0,
            "{:?}",
            full.public.entries
        );
        assert_eq!(full.public.summary.movable, 1, "{:?}", full.public.entries);
        let built = build_album_plan_for_path(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
            &unknown_track.path,
        )
        .unwrap();
        assert_eq!(
            built.public.summary.conflicts, 0,
            "{:?}",
            built.public.entries
        );
        assert_eq!(
            built.public.summary.movable, 1,
            "{:?}",
            built.public.entries
        );
        assert!(built.album_moves.is_empty());
        assert_eq!(built.moves.len(), 1);

        let journal = journal_from_plan(&built, "manual-merge-vocal");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        let moved = vocal_target.join("03 unknown.flac");
        assert!(moved.is_file());
        assert!(!unknown_song.exists());
        assert!(vocal_target.join("cover.jpg").is_file());
        let moved_track = db
            .get_track_by_path(moved.to_string_lossy().as_ref())
            .unwrap()
            .expect("merged track");
        assert_eq!(moved_track.album, "Album");
        assert_eq!(
            moved_track.cover_path.as_deref(),
            Some(vocal_target.join("cover.jpg").to_string_lossy().as_ref())
        );
        let vocal = db.vocal_snapshot().unwrap();
        assert!(vocal.entries.iter().any(|entry| {
            entry.path == moved.to_string_lossy()
                && entry.class == VocalClass::Vocal
                && entry.source == VocalSource::Manual
        }));

        let journal_path = journal_path(&journal_dir, "manual-merge-vocal");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(unknown_song.is_file());
        assert!(!album.join("01 vocal.flac").is_file());
        assert!(!moved.exists());
        let restored = db
            .get_track_by_path(&unknown_track.path)
            .unwrap()
            .expect("restored leftover");
        assert_eq!(restored.album, "Album");
        assert_eq!(restored.cover_path.as_deref(), Some(cover_text.as_str()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn manual_instrumental_merge_writes_suffix_tag_and_rolls_back() {
        let base = temp_root("manual-merge-inst");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let vocal_song = album.join("01 vocal.flac");
        let inst_song = album.join("02 inst.flac");
        let unknown_song = album.join("03 unknown.flac");
        let cover = album.join("cover.jpg");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        write_test_flac(&unknown_song);
        fs::write(&cover, b"cover").unwrap();
        let cover_text = cover.to_string_lossy().into_owned();
        let mut vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        vocal_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&vocal_track).unwrap();
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        let mut inst_track = add_track(&db, &inst_song, "Inst", None);
        inst_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&inst_track).unwrap();
        set_model_class(&db, &inst_track, VocalClass::Instrumental);
        let mut unknown_track = add_track(&db, &unknown_song, "Unknown", None);
        unknown_track.cover_path = Some(cover_text.clone());
        db.upsert_track(&unknown_track).unwrap();

        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "manual-inst-initial");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        let inst_target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)");
        assert!(inst_target.join("02 inst.flac").is_file());
        assert!(album.join("03 unknown.flac").is_file());

        db.set_vocal_manual(&unknown_track.path, VocalClass::Instrumental)
            .unwrap();
        let built = build_album_plan_for_path(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
            &unknown_track.path,
        )
        .unwrap();
        assert_eq!(
            built.public.summary.conflicts, 0,
            "{:?}",
            built.public.entries
        );
        assert_eq!(
            built.public.summary.movable, 1,
            "{:?}",
            built.public.entries
        );
        assert!(built.album_moves.is_empty());
        assert_eq!(built.moves.len(), 1);
        assert_eq!(built.moves[0].tags.len(), 1);

        let journal = journal_from_plan(&built, "manual-merge-inst");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        let moved = inst_target.join("03 unknown.flac");
        assert!(moved.is_file());
        assert!(!unknown_song.exists());
        assert_eq!(
            crate::metadata::probe::probe_file(&moved)
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("Album (Instrumental)")
        );
        let moved_track = db
            .get_track_by_path(moved.to_string_lossy().as_ref())
            .unwrap()
            .expect("merged instrumental track");
        assert_eq!(moved_track.album, "Album (Instrumental)");
        assert_eq!(
            moved_track.cover_path.as_deref(),
            Some(inst_target.join("cover.jpg").to_string_lossy().as_ref())
        );

        let journal_path = journal_path(&journal_dir, "manual-merge-inst");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(unknown_song.is_file());
        assert!(!moved.exists());
        assert_eq!(
            crate::metadata::probe::probe_file(&unknown_song)
                .unwrap()
                .tags
                .album
                .as_deref(),
            None
        );
        let restored = db
            .get_track_by_path(&unknown_track.path)
            .unwrap()
            .expect("restored leftover");
        assert_eq!(restored.album, "Album");
        assert_eq!(restored.cover_path.as_deref(), Some(cover_text.as_str()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn pure_instrumental_album_renames_to_instrumental_and_rolls_back() {
        let base = temp_root("instrumental-rename");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let song1 = album.join("01.flac");
        let song2 = album.join("02.flac");
        let cover = album.join("cover.jpg");
        write_test_flac(&song1);
        write_test_flac(&song2);
        fs::write(&cover, b"cover").unwrap();
        let mut track1 = add_track(&db, &song1, "One", None);
        track1.cover_path = Some(cover.to_string_lossy().into_owned());
        db.upsert_track(&track1).unwrap();
        set_model_class(&db, &track1, VocalClass::Instrumental);
        let mut track2 = add_track(&db, &song2, "Two", None);
        track2.cover_path = Some(cover.to_string_lossy().into_owned());
        db.upsert_track(&track2).unwrap();
        set_model_class(&db, &track2, VocalClass::Instrumental);

        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 1);
        assert_eq!(built.album_moves.len(), 1);
        let entry = &built.public.entries[0];
        assert_eq!(entry.action, OrganizeAction::Move);
        assert_eq!(entry.category, CATEGORY_INSTRUMENTAL);
        assert_eq!(
            entry.target,
            root.join("纯音乐")
                .join("Artist")
                .join("Album (Instrumental)")
                .to_string_lossy()
        );
        let target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)");
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "inst-rename-apply");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();

        assert!(!album.exists());
        assert!(target.join("01.flac").is_file());
        assert!(target.join("cover.jpg").is_file());
        let moved1 = db
            .get_track_by_path(&target.join("01.flac").to_string_lossy())
            .unwrap()
            .expect("moved instrumental");
        assert_eq!(moved1.album, "Album (Instrumental)");
        assert_eq!(
            moved1.cover_path.as_deref(),
            Some(target.join("cover.jpg").to_string_lossy().as_ref())
        );

        assert_eq!(
            crate::metadata::probe::probe_file(&target.join("01.flac"))
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("Album (Instrumental)")
        );
        let journal_path = journal_path(&journal_dir, "inst-rename-apply");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(album.join("01.flac").is_file());
        assert!(album.join("cover.jpg").is_file());
        assert!(!target.exists());
        let restored = db
            .get_track_by_path(&song1.to_string_lossy())
            .unwrap()
            .expect("restored instrumental");
        assert_eq!(restored.album, "Album");
        assert!(
            crate::metadata::probe::probe_file(&song1)
                .unwrap()
                .tags
                .album
                .is_none()
        );
        assert_eq!(
            restored.cover_path.as_deref(),
            Some(cover.to_string_lossy().as_ref())
        );

        // Already-suffixed instrumentals are left alone.
        let settled = root
            .join("纯音乐")
            .join("Artist")
            .join("Settled (Instrumental)");
        fs::create_dir_all(&settled).unwrap();
        let settled_song = settled.join("01.flac");
        write_test_flac_with_album(&settled_song, "Settled (Instrumental)");
        let mut settled_track = Track {
            album: "Settled (Instrumental)".into(),
            ..add_track(&db, &settled_song, "Settled", None)
        };
        settled_track.album = "Settled (Instrumental)".into();
        db.upsert_track(&settled_track).unwrap();
        set_model_class(&db, &settled_track, VocalClass::Instrumental);
        let built = build_album_plan_for(&db, &root);
        let settled_entry = built
            .public
            .entries
            .iter()
            .find(|entry| entry.source == settled.to_string_lossy())
            .unwrap();
        assert_eq!(settled_entry.action, OrganizeAction::Skip);
        assert_eq!(
            settled_entry.reason_code.as_deref(),
            Some("already_organized")
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn nested_album_cover_files_do_not_collide_with_parent_album_targets() {
        let base = temp_root("nested-cover");
        let root = base.join("music");
        let release = root.join("Artist").join("Release");
        let nested = release.join("MUSIC PARTS").join("FLAC+JPG+LOG");
        fs::create_dir_all(&nested).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let root_vocal = release.join("01 root vocal.flac");
        let root_inst = release.join("02 root inst.flac");
        let nested_vocal = nested.join("01 nested vocal.flac");
        let nested_inst = nested.join("02 nested inst.flac");
        for song in [&root_vocal, &root_inst, &nested_vocal, &nested_inst] {
            write_test_flac(song);
        }
        fs::write(release.join("cover.jpg"), b"root-cover").unwrap();
        fs::write(nested.join("Cover.jpg"), b"nested-cover").unwrap();
        let root_track = add_track(&db, &root_vocal, "Root Vocal", None);
        let root_inst_track = add_track(&db, &root_inst, "Root Inst", None);
        let nested_track = add_track(&db, &nested_vocal, "Nested Vocal", None);
        let nested_inst_track = add_track(&db, &nested_inst, "Nested Inst", None);
        set_model_class(&db, &root_track, VocalClass::Vocal);
        set_model_class(&db, &root_inst_track, VocalClass::Instrumental);
        set_model_class(&db, &nested_track, VocalClass::Vocal);
        set_model_class(&db, &nested_inst_track, VocalClass::Instrumental);

        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.public.summary.conflicts, 0,
            "{:?}",
            built.public.entries
        );
        assert_eq!(built.public.summary.movable, 4);
        let root_entries: Vec<_> = built
            .public
            .entries
            .iter()
            .filter(|entry| entry.source == release.to_string_lossy())
            .collect();
        assert_eq!(root_entries.len(), 2);
        assert!(root_entries.iter().all(|entry| {
            entry
                .companions
                .iter()
                .all(|companion| !companion.source.ends_with("Cover.jpg"))
        }));
        let nested_entries: Vec<_> = built
            .public
            .entries
            .iter()
            .filter(|entry| entry.source == nested.to_string_lossy())
            .collect();
        assert_eq!(nested_entries.len(), 2);
        assert!(nested_entries.iter().any(|entry| {
            entry
                .companions
                .iter()
                .any(|companion| companion.source.ends_with("Cover.jpg"))
        }));
        assert!(nested_entries.iter().all(|entry| {
            entry
                .companions
                .iter()
                .all(|companion| companion.target.contains("FLAC+JPG+LOG"))
        }));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn same_path_album_rename_keeps_cue_media_path() {
        let base = temp_root("same-path-media");
        let db = Db::open(&base.join("library.db")).unwrap();
        let media = joined(&["music", "album.flac"]);
        let track = Track {
            path: format!("{media}#cue1"),
            media_path: Some(media.clone()),
            album: "Album".into(),
            ..Track::default()
        };
        db.upsert_track(&track).unwrap();
        let path_move = TrackPathMove {
            old_path: track.path.clone(),
            new_path: track.path.clone(),
            old_media: None,
            new_media: None,
            old_album: Some("Album".into()),
            new_album: Some("Album (Instrumental)".into()),
            old_cover: None,
            new_cover: None,
            reset_album_aggregates: false,
        };
        let (_, warnings) = db.relocate_paths(&[path_move], &[], &[], false).unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let moved = db.get_track_by_path(&track.path).unwrap().unwrap();
        assert_eq!(moved.album, "Album (Instrumental)");
        assert_eq!(moved.media_path.as_deref(), Some(media.as_str()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn metadata_rollback_uses_cas_and_preserves_user_edits() {
        let base = temp_root("meta-cas");
        let db = Db::open(&base.join("library.db")).unwrap();
        let old = joined(&["music", "Album", "song.flac"]);
        let new = joined(&["music", "纯音乐", "Album (Instrumental)", "song.flac"]);
        let old_cover = joined(&["music", "Album", "cover.jpg"]);
        let new_cover = joined(&["music", "纯音乐", "Album (Instrumental)", "cover.jpg"]);
        let user_cover = joined(&["music", "user-cover.jpg"]);
        let track = Track {
            path: old.clone(),
            album: "Album".into(),
            cover_path: Some(old_cover.clone()),
            ..Track::default()
        };
        db.upsert_track(&track).unwrap();
        let applied = TrackPathMove {
            old_path: old.clone(),
            new_path: new.clone(),
            old_media: None,
            new_media: None,
            old_album: Some("Album".into()),
            new_album: Some("Album (Instrumental)".into()),
            old_cover: Some(old_cover.clone()),
            new_cover: Some(new_cover.clone()),
            reset_album_aggregates: false,
        };
        let (_, warnings) = db
            .relocate_paths(std::slice::from_ref(&applied), &[], &[], false)
            .unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");

        let mut edited = db.get_track_by_path(&new).unwrap().unwrap();
        edited.album = "User Album".into();
        edited.cover_path = Some(user_cover.clone());
        db.upsert_track(&edited).unwrap();

        let inverse = TrackPathMove {
            old_path: new.clone(),
            new_path: old.clone(),
            old_media: None,
            new_media: None,
            old_album: Some("Album (Instrumental)".into()),
            new_album: Some("Album".into()),
            old_cover: Some(new_cover),
            new_cover: Some(old_cover),
            reset_album_aggregates: false,
        };
        let (_, warnings) = db.relocate_paths(&[inverse], &[], &[], true).unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings.iter().any(|warning| warning.contains("专辑")));
        assert!(warnings.iter().any(|warning| warning.contains("封面")));
        let restored = db.get_track_by_path(&old).unwrap().unwrap();
        assert_eq!(restored.album, "User Album");
        assert_eq!(restored.cover_path.as_deref(), Some(user_cover.as_str()));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn split_invalidates_album_aggregates_and_retires_legacy_album_row() {
        let base = temp_root("split-aggregates");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let vocal_song = album.join("01 vocal.flac");
        let inst_song = album.join("02 inst.flac");
        write_test_flac(&vocal_song);
        write_test_flac(&inst_song);
        let vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        let inst_track = add_track(&db, &inst_song, "Inst", None);
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        set_model_class(&db, &inst_track, VocalClass::Instrumental);
        let ids: Vec<i64> = db
            .list_tracks()
            .unwrap()
            .into_iter()
            .map(|track| track.id)
            .collect();
        db.set_album_loudness(&ids, -14.0, 0.9).unwrap();
        db.refresh_album_vocal_model().unwrap();
        let album_key = album.to_string_lossy().into_owned();
        assert!(db.album_vocal_row(&album_key).unwrap().is_some());

        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "split-aggregates");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        for track in db.list_tracks().unwrap() {
            assert!(track.album_lufs.is_none(), "{}", track.path);
            assert!(track.album_lufs_peak.is_none(), "{}", track.path);
            assert!(track.replaygain_album_gain.is_none(), "{}", track.path);
            assert!(track.replaygain_album_peak.is_none(), "{}", track.path);
        }
        assert!(db.album_vocal_row(&album_key).unwrap().is_none());

        let journal_path = journal_path(&journal_dir, "split-aggregates");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(db.album_vocal_row(&album_key).unwrap().is_some());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn journal_integrity_rejects_tampering_and_loads_legacy_entries() {
        let base = temp_root("journal-integrity");
        let journal = test_journal("j1", Vec::new(), Vec::new());
        write_journal(&base, &journal).unwrap();
        let path = journal_path(&base, "j1");
        let loaded = load_journal(&path).unwrap();
        assert_eq!(loaded.format, JOURNAL_FORMAT);
        assert_eq!(loaded.version, JOURNAL_VERSION);
        assert!(!loaded.checksum.is_empty());

        let text = fs::read_to_string(&path).unwrap();
        let tampered = text.replacen("\"applied\"", "\"rolled_back\"", 1);
        assert_ne!(text, tampered);
        fs::write(&path, tampered).unwrap();
        assert!(load_journal(&path).is_err());

        let legacy = r#"{"id":"legacy","created_at":1,"updated_at":1,"state":"applied","files":[],"tracks":[],"bytes":0}"#;
        fs::write(&path, legacy).unwrap();
        let loaded = load_journal(&path).unwrap();
        assert_eq!(loaded.id, "legacy");
        assert_eq!(loaded.version, 1);
        assert!(!is_recoverable_journal(&loaded));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn file_moves_and_copies_never_overwrite_existing_targets() {
        let base = temp_root("no-clobber");
        let source = base.join("source.flac");
        let target = base.join("target.flac");
        fs::write(&source, b"new").unwrap();
        fs::write(&target, b"existing").unwrap();

        assert!(move_file(&source, &target).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"new");
        assert_eq!(fs::read(&target).unwrap(), b"existing");

        assert!(copy_file(&source, &target).is_err());
        assert_eq!(fs::read(&source).unwrap(), b"new");
        assert_eq!(fs::read(&target).unwrap(), b"existing");
        assert!(!path_exists(&temp_sibling(&target)));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn restore_resolves_verified_duplicates_and_protects_replaced_copies() {
        let base = temp_root("restore-duplicates");
        let source = base.join("source.flac");
        let target = base.join("target.flac");
        fs::write(&source, b"same").unwrap();
        fs::write(&target, b"same").unwrap();
        let mut journal = test_journal(
            "duplicate",
            vec![journal_file(&source, &target, "audio", false)],
            Vec::new(),
        );
        let (restored, warnings) = restore_files(&journal, None).unwrap();
        assert_eq!(restored, 1);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert!(source.is_file());
        assert!(!target.exists());

        fs::write(&source, b"left").unwrap();
        fs::write(&target, b"right").unwrap();
        journal.files = vec![journal_file(&source, &target, "audio", false)];
        assert!(restore_files(&journal, None).is_err());
        assert!(source.is_file() && target.is_file());

        let cover_source = base.join("cover-src.jpg");
        let cover_target = base.join("cover-dst.jpg");
        fs::write(&cover_source, b"original-cover").unwrap();
        fs::write(&cover_target, b"user-cover").unwrap();
        journal.files = vec![journal_file(&cover_source, &cover_target, "cover", true)];
        let (restored, warnings) = restore_files(&journal, None).unwrap();
        assert_eq!(restored, 0);
        assert_eq!(warnings.len(), 1);
        assert!(warnings[0].contains("已被修改"));
        assert_eq!(fs::read(&cover_target).unwrap(), b"user-cover");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn interrupted_apply_after_db_commit_is_recovered() {
        let base = temp_root("recover-db-commit");
        let root = base.join("music");
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let song = album.join("song.flac");
        fs::write(&song, b"audio").unwrap();
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "recover-db-commit");
        write_journal(&journal_dir, &journal).unwrap();
        let target = root.join("人声").join("Album").join("song.flac");
        move_file(&song, &target).unwrap();
        db_apply_journal(&db, &journal).unwrap();

        let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(song.is_file());
        assert!(!target.exists());
        assert!(
            db.get_track_by_path(&song.to_string_lossy())
                .unwrap()
                .is_some()
        );
        assert!(
            db.get_track_by_path(&target.to_string_lossy())
                .unwrap()
                .is_none()
        );
        let loaded = load_journal(&journal_path(&journal_dir, "recover-db-commit")).unwrap();
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn interrupted_apply_is_recovered_on_startup() {
        let base = temp_root("recover-apply");
        let root = base.join("music");
        let album = root.join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let song = album.join("song.flac");
        fs::write(&song, b"audio").unwrap();
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "recover-apply");
        write_journal(&journal_dir, &journal).unwrap();
        let target = root.join("人声").join("Album").join("song.flac");
        move_file(&song, &target).unwrap();

        let errors = recover_interrupted_journals(&db, None, &journal_dir, None);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(song.is_file());
        assert!(!target.exists());
        let loaded = load_journal(&journal_path(&journal_dir, "recover-apply")).unwrap();
        assert_eq!(loaded.state, "rolled_back");
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn newer_overlapping_journal_blocks_older_rollback() {
        let base = temp_root("journal-order");
        let older = test_journal(
            "older",
            vec![JournalFile {
                source: joined(&["music", "old", "Album"]),
                target: joined(&["music", "new", "Album"]),
                kind: "album".into(),
                copy: false,
                state: String::new(),
                source_size: None,
                source_mtime: None,
                content_hash: None,
            }],
            Vec::new(),
        );
        let mut newer = test_journal(
            "newer",
            vec![JournalFile {
                source: joined(&["music", "new", "Album", "01.flac"]),
                target: joined(&["music", "other", "01.flac"]),
                kind: "audio".into(),
                copy: false,
                state: String::new(),
                source_size: None,
                source_mtime: None,
                content_hash: None,
            }],
            Vec::new(),
        );
        newer.created_at = 2;
        write_journal(&base, &older).unwrap();
        write_journal(&base, &newer).unwrap();
        assert_eq!(
            newer_overlapping_journal(&base, &older),
            Some(("newer".into(), "applied".into()))
        );
        newer.state = "rolled_back".into();
        write_journal(&base, &newer).unwrap();
        assert!(newer_overlapping_journal(&base, &older).is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn plan_token_changes_when_source_file_metadata_changes() {
        let base = temp_root("token-metadata");
        let root = base.join("music");
        fs::create_dir_all(&root).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let song = root.join("song.flac");
        fs::write(&song, b"audio").unwrap();
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        let first = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        let file = fs::OpenOptions::new().write(true).open(&song).unwrap();
        file.set_modified(UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
        drop(file);
        let second = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_ne!(first.public.token, second.public.token);
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn directory_copy_preserves_symlinks() {
        let base = temp_root("dir-symlink");
        let source = base.join("source");
        let target = base.join("target");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("song.flac"), b"audio").unwrap();
        std::os::unix::fs::symlink("song.flac", source.join("link.flac")).unwrap();
        copy_dir_tree(&source, &target).unwrap();
        assert_eq!(fs::read(target.join("song.flac")).unwrap(), b"audio");
        assert_eq!(
            fs::read_link(target.join("link.flac")).unwrap(),
            PathBuf::from("song.flac")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unsupported_format_album_conflicts_before_moving() {
        let base = temp_root("unsupported-tag");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        let song = album.join("01.wv");
        fs::copy(&corpus, &song).unwrap();
        let track = add_track(&db, &song, "Song", None);
        set_model_class(&db, &track, VocalClass::Instrumental);
        let built = build_album_plan_for(&db, &root);
        assert_eq!(built.public.summary.movable, 0);
        assert_eq!(built.public.summary.conflicts, 1);
        let entry = &built.public.entries[0];
        assert_eq!(entry.action, OrganizeAction::Conflict);
        let reason = entry.reason.as_deref().unwrap_or_default();
        assert!(
            reason.contains("不支持写入") || reason.contains("无法读取"),
            "{reason}"
        );
        assert!(built.moves.is_empty() && built.album_moves.is_empty());
        assert!(song.is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn tag_write_failure_rolls_back_prior_tag_and_moved_files() {
        use std::os::unix::fs::PermissionsExt;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let base = temp_root("tag-fail");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let first = album.join("01.flac");
        let second = album.join("02.flac");
        write_test_flac(&first);
        write_test_flac(&second);
        let t1 = add_track(&db, &first, "One", None);
        let t2 = add_track(&db, &second, "Two", None);
        set_model_class(&db, &t1, VocalClass::Instrumental);
        set_model_class(&db, &t2, VocalClass::Instrumental);
        // Second file is readable for planning, but its temp copy keeps 0444
        // permissions and fails the read/write tag save during apply.
        fs::set_permissions(&second, fs::Permissions::from_mode(0o444)).unwrap();
        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.public.summary.movable, 1,
            "{:?}",
            built.public.entries
        );
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "tag-fail");
        write_journal(&journal_dir, &journal).unwrap();
        let error = run_apply(&db, None, &journal_dir, &journal).unwrap_err();
        assert!(error.to_string().contains("02.flac"), "{error}");
        let loaded = load_journal(&journal_path(&journal_dir, "tag-fail")).unwrap();
        assert_eq!(loaded.state, "rolled_back", "{:?}", loaded.error);
        assert!(loaded.error.is_some());
        assert!(first.is_file() && second.is_file());
        assert!(
            !root
                .join("纯音乐")
                .join("Artist")
                .join("Album (Instrumental)")
                .exists()
        );
        assert!(
            crate::metadata::probe::probe_file(&first)
                .unwrap()
                .tags
                .album
                .is_none(),
            "prior tag write must be rolled back"
        );
        let stored = db.get_track_by_path(&t1.path).unwrap().unwrap();
        assert_eq!(stored.album, "Album");
        let _ = fs::set_permissions(&second, fs::Permissions::from_mode(0o644));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn rollback_tag_conflict_preserves_external_edit() {
        let base = temp_root("tag-conflict");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let song = album.join("01.flac");
        write_test_flac(&song);
        let track = add_track(&db, &song, "One", None);
        set_model_class(&db, &track, VocalClass::Instrumental);
        let built = build_album_plan_for(&db, &root);
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "tag-conflict");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        let target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)")
            .join("01.flac");
        let temp = target.with_file_name(".external-tag.flac");
        crate::metadata::write::rewrite_album_tag(&target, &temp, "flac", Some("User Album"))
            .unwrap();
        crate::metadata::util::replace_file(&temp, &target).unwrap();
        let journal_path = journal_path(&journal_dir, "tag-conflict");
        let applied = load_journal(&journal_path).unwrap();
        let error = run_rollback(&db, None, &journal_path, &applied, None).unwrap_err();
        assert!(error.to_string().contains("冲突"), "{error}");
        assert_eq!(
            crate::metadata::probe::probe_file(&target)
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("User Album")
        );
        assert!(target.is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn journal_v2_remains_loadable_and_recoverable() {
        let base = temp_root("journal-v2");
        let mut journal = test_journal("v2", Vec::new(), Vec::new());
        journal.version = 2;
        journal.state = "applying".into();
        journal.checksum = journal_checksum(&journal).unwrap();
        fs::write(
            journal_path(&base, "v2"),
            serde_json::to_vec_pretty(&journal).unwrap(),
        )
        .unwrap();
        let loaded = load_journal(&journal_path(&base, "v2")).unwrap();
        assert_eq!(loaded.version, 2);
        assert!(is_recoverable_journal(&loaded));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn legacy_leftovers_merge_into_same_existing_instrumental_album() {
        let base = temp_root("legacy-merge-existing");
        let root = base.join("music");
        let original = root.join("Artist").join("Album");
        let vocal_dir = root.join("人声").join("Artist").join("Album");
        let target = root
            .join("纯音乐")
            .join("Artist")
            .join("Album (Instrumental)");
        fs::create_dir_all(&original).unwrap();
        fs::create_dir_all(&vocal_dir).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("cover.jpg"), b"existing cover").unwrap();

        let db = Db::open(&base.join("library.db")).unwrap();
        let leftover = original.join("01.flac");
        let vocal = vocal_dir.join("02 vocal.flac");
        let inst_leftover = vocal_dir.join("03 inst.flac");
        write_test_flac(&leftover);
        write_test_flac(&vocal);
        write_test_flac(&inst_leftover);
        let t1 = add_track(&db, &leftover, "Leftover", None);
        let t2 = add_track(&db, &vocal, "Vocal", None);
        let t3 = add_track(&db, &inst_leftover, "Inst", None);
        set_model_class(&db, &t1, VocalClass::Instrumental);
        set_model_class(&db, &t2, VocalClass::Vocal);
        set_model_class(&db, &t3, VocalClass::Instrumental);

        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.public.summary.conflicts, 0,
            "{:?}",
            built.public.entries
        );
        assert_eq!(
            built
                .public
                .entries
                .iter()
                .filter(|entry| entry.action == OrganizeAction::Move
                    && entry.target == target.to_string_lossy())
                .count(),
            2,
            "{:?}",
            built.public.entries
        );

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "legacy-merge");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        assert!(target.join("01.flac").is_file());
        assert!(target.join("03 inst.flac").is_file());
        assert!(vocal_dir.join("02 vocal.flac").is_file());
        assert!(target.join("cover.jpg").is_file());
        assert!(!original.exists());

        let journal_path = journal_path(&journal_dir, "legacy-merge");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(leftover.is_file());
        assert!(inst_leftover.is_file());
        assert!(!target.join("01.flac").exists());
        assert!(!target.join("03 inst.flac").exists());
        assert!(target.join("cover.jpg").is_file());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn existing_instrumental_directory_skips_unsupported_tag_format() {
        let base = temp_root("repair-unsupported");
        let root = base.join("music");
        let settled = root
            .join("纯音乐")
            .join("Artist")
            .join("Settled (Instrumental)");
        fs::create_dir_all(&settled).unwrap();
        let song = settled.join("01.flac");
        write_test_flac(&song);
        let unsupported = settled.join("02.wv");
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        fs::copy(&corpus, &unsupported).unwrap();

        let db = Db::open(&base.join("library.db")).unwrap();
        let mut track = add_track(&db, &song, "Song", None);
        track.album = "Settled (Instrumental)".into();
        db.upsert_track(&track).unwrap();
        set_model_class(&db, &track, VocalClass::Instrumental);
        let mut wv_track = add_track(&db, &unsupported, "Unsupported", None);
        wv_track.album = "Settled (Instrumental)".into();
        db.upsert_track(&wv_track).unwrap();
        set_model_class(&db, &wv_track, VocalClass::Instrumental);

        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.public.summary.conflicts, 0,
            "{:?}",
            built.public.entries
        );
        assert_eq!(built.public.summary.movable, 1);
        assert_eq!(built.moves.len(), 1);
        assert_eq!(built.moves[0].tags.len(), 1);
        assert_eq!(built.moves[0].tags[0].path, song.to_string_lossy().as_ref());

        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "repair-unsupported");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        assert_eq!(
            crate::metadata::probe::probe_file(&song)
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("Settled (Instrumental)")
        );
        let journal_path = journal_path(&journal_dir, "repair-unsupported");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(
            crate::metadata::probe::probe_file(&song)
                .unwrap()
                .tags
                .album
                .is_none()
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn existing_instrumental_directory_repairs_missing_embedded_album_tag() {
        let base = temp_root("repair-tag");
        let root = base.join("music");
        let settled = root
            .join("纯音乐")
            .join("Artist")
            .join("Settled (Instrumental)");
        fs::create_dir_all(&settled).unwrap();
        // Directory and DB already carry the suffix, but the actual audio tag
        // predates the organizer tag-write change.
        let song = settled.join("01.flac");
        write_test_flac(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let mut track = add_track(&db, &song, "Song", None);
        track.album = "Settled (Instrumental)".into();
        db.upsert_track(&track).unwrap();
        set_model_class(&db, &track, VocalClass::Instrumental);

        let built = build_album_plan_for(&db, &root);
        assert_eq!(
            built.public.summary.movable, 1,
            "{:?}",
            built.public.entries
        );
        assert!(built.moves.len() == 1);
        assert!(built.moves[0].files.is_empty());
        assert_eq!(built.moves[0].tags.len(), 1);
        assert_eq!(built.moves[0].tags[0].path, song.to_string_lossy().as_ref());
        let journal_dir = base.join("journals");
        let journal = journal_from_plan(&built, "repair-tag");
        write_journal(&journal_dir, &journal).unwrap();
        run_apply(&db, None, &journal_dir, &journal).unwrap();
        assert_eq!(
            crate::metadata::probe::probe_file(&song)
                .unwrap()
                .tags
                .album
                .as_deref(),
            Some("Settled (Instrumental)")
        );
        let journal_path = journal_path(&journal_dir, "repair-tag");
        let applied = load_journal(&journal_path).unwrap();
        run_rollback(&db, None, &journal_path, &applied, None).unwrap();
        assert!(
            crate::metadata::probe::probe_file(&song)
                .unwrap()
                .tags
                .album
                .is_none(),
            "rollback must restore the pre-repair missing album tag"
        );
        let _ = fs::remove_dir_all(&base);
    }
}
