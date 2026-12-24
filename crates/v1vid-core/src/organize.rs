//! User-initiated, classification-based file relocation with dry-run plans,
//! conflict checks, persistent journals and rollback.
//!
//! This module is independent from the vocal classification job. It only moves
//! files when the user confirms a previously previewed plan token while
//! playback is stopped, and it updates SQLite/player paths in step with the
//! filesystem operations.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::album;
use crate::api::dto::{
    OrganizeAction, OrganizeJournalSummary, OrganizeMode, OrganizePlan, OrganizePlanEntry,
    OrganizePlanFile, OrganizeStatus, OrganizeSummary, VocalClass, VocalEntry, VocalSource,
};
use crate::cue;
use crate::db::{AlbumKeyMove, Db, StoredAlbumVocal, TrackPathMove};
use crate::error::{Error, Result};
use crate::model::{PlaybackStatus, Track};
use crate::paths;
use crate::player::Player;

pub const CATEGORY_VOCAL: &str = "人声";
pub const CATEGORY_INSTRUMENTAL: &str = "纯音乐";
pub const CATEGORY_UNKNOWN: &str = "未判定";

const JOURNAL_KEEP: usize = 50;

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
}

/// Persistent record of one apply operation, enough to restore files and DB
/// paths in reverse.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct OrganizeJournal {
    pub id: String,
    pub created_at: u64,
    pub updated_at: u64,
    /// `applying`, `applied`, `rolling_back` or `rolled_back`.
    pub state: String,
    pub files: Vec<JournalFile>,
    pub tracks: Vec<TrackPathMove>,
    /// Album-level row key/state moves; empty for legacy file-mode journals.
    #[serde(default)]
    pub albums: Vec<AlbumKeyMove>,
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
    album: AlbumKeyMove,
}

/// A plan plus the executable details hidden from the wire DTO.
#[derive(Debug, Clone)]
pub(crate) struct BuiltPlan {
    pub mode: OrganizeMode,
    pub public: OrganizePlan,
    pub moves: Vec<PlannedMove>,
    pub album_moves: Vec<PlannedAlbumMove>,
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

fn copy_file(source: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    fs::copy(source, target).map(|_| ()).map_err(|error| {
        Error::Other(format!(
            "复制失败 {} -> {}: {error}",
            source.display(),
            target.display()
        ))
    })
}

fn remove_empty_dir_tree(directory: &Path) -> bool {
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    let mut empty = true;
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            empty = false;
            continue;
        };
        if meta.is_dir() {
            if !remove_empty_dir_tree(&path) {
                empty = false;
            }
        } else {
            empty = false;
        }
    }
    empty && fs::remove_dir(directory).is_ok()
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

fn plan_token(mode: OrganizeMode, entries: &[OrganizePlanEntry]) -> String {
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

fn build_file_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
) -> Result<BuiltPlan> {
    let tracks = db.list_tracks()?;
    let vocal_snapshot = db.vocal_snapshot()?;
    let vocal_map: HashMap<&str, &VocalEntry> = vocal_snapshot
        .entries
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

        let mut stale = false;
        let mut classes: Vec<VocalClass> = Vec::with_capacity(group.len());
        for track in &group {
            match vocal_map.get(track.path.as_str()) {
                Some(entry) if entry.stale => {
                    stale = true;
                    classes.push(entry.class);
                }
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

        let skip_reason = if stale {
            Some("分类结果已过期，请先重新分析".to_string())
        } else if unique_classes.len() > 1 {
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
        if path_exists(&target_path) {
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
            if path_exists(companion_target) {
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
    let token = plan_token(OrganizeMode::File, &entries);
    let public = OrganizePlan {
        mode: OrganizeMode::File,
        token,
        entries,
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
    let tracks = db.list_tracks()?;
    let vocal_snapshot = db.vocal_snapshot()?;
    let vocal_map: HashMap<&str, &VocalEntry> = vocal_snapshot
        .entries
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let existing_paths: HashSet<String> = tracks.iter().map(|track| track.path.clone()).collect();
    let groups = album::album_groups(&tracks);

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
        companions: Vec<OrganizePlanFile>,
        bytes: u64,
    }

    let mut entries = Vec::with_capacity(groups.len());
    let mut file_moves: Vec<PlannedMove> = Vec::new();
    let mut album_moves: Vec<PlannedAlbumMove> = Vec::new();
    let mut cleanup_dirs: Vec<String> = Vec::new();
    let mut rollback_cleanup_dirs: Vec<String> = Vec::new();
    let mut planned_targets: HashSet<String> = HashSet::new();
    let album_dirs: HashSet<PathBuf> = groups.iter().map(|group| group.dir.clone()).collect();

    for group in &groups {
        let is_cue = album::group_is_cue(group);
        let aggregate = album::aggregate_model(&group.tracks, &vocal_map, false);
        let any_stale = group.tracks.iter().any(|track| {
            vocal_map
                .get(track.path.as_str())
                .is_some_and(|entry| entry.stale)
        });
        let all_cue_manual = !is_cue
            || group.tracks.iter().all(|track| {
                vocal_map
                    .get(track.path.as_str())
                    .is_some_and(|entry| entry.source == VocalSource::Manual && !entry.stale)
            });
        let album_class = aggregate.class;
        let source_dir = group.dir.clone();
        let source_text = group.key.clone();
        let (bytes, file_count) = if source_dir.is_dir() {
            directory_stats(&source_dir)
        } else {
            (0, 0)
        };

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
        if any_stale {
            skip_entry(
                source_text.clone(),
                class_category(Some(album_class)).to_string(),
                "stale",
                "存在过期的单曲分类，请重新分析后再整理",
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

        if uniform_vocal || uniform_instrumental {
            let category = if uniform_instrumental {
                CATEGORY_INSTRUMENTAL
            } else {
                CATEGORY_VOCAL
            };
            let target_relative = if uniform_instrumental {
                instrumental_relative(&base_relative)
            } else {
                vocal_relative(&base_relative)
            };
            let target_dir = root.join(category).join(&target_relative);
            let target_text = target_dir.to_string_lossy().into_owned();

            let mut track_moves = Vec::with_capacity(group.tracks.len());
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
                let new_media = new_media_path.to_string_lossy().into_owned();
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
                if track_moves.is_empty() {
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
                });
                continue;
            }

            let mut conflict: Option<String> = None;
            if path_exists(&target_dir) {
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

            let old_row = db.album_vocal_row(&group.key)?;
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
                companions: Vec::new(),
                bytes: 0,
            });
        }

        let mut side_error: Option<String> = None;
        for side in &mut sides {
            let target_changed = side.target_dir != source_dir;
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
                let new_media = new_media_path.to_string_lossy().into_owned();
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
        let cover_files = collect_album_cover_files(&group.tracks, &source_dir, &album_dirs);
        if !cover_files.is_empty() && !sides.is_empty() {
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
                if path_exists(&side.target_dir) {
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
                if planned_targets.contains(&side.target_text)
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

        let mut any_side_changes = false;
        for side in sides {
            let has_changes = !side.files.is_empty() || !side.track_moves.is_empty();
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
    let token = plan_token(OrganizeMode::Album, &entries);
    let public = OrganizePlan {
        mode: OrganizeMode::Album,
        token,
        entries,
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
        cleanup_dirs,
        rollback_cleanup_dirs,
    })
}

fn copy_dir_tree(source: &Path, target: &Path) -> Result<()> {
    fs::create_dir_all(target)
        .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", target.display())))?;
    let entries = fs::read_dir(source)
        .map_err(|error| Error::Other(format!("读取目录失败 {}: {error}", source.display())))?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            Error::Other(format!("读取目录项失败 {}: {error}", source.display()))
        })?;
        let from = entry.path();
        let to = target.join(entry.file_name());
        let meta = fs::symlink_metadata(&from)
            .map_err(|error| Error::Other(format!("读取元数据失败 {}: {error}", from.display())))?;
        if meta.is_dir() {
            copy_dir_tree(&from, &to)?;
        } else if meta.is_file() {
            fs::copy(&from, &to).map_err(|error| {
                Error::Other(format!(
                    "复制失败 {} -> {}: {error}",
                    from.display(),
                    to.display()
                ))
            })?;
        }
    }
    Ok(())
}

fn temp_sibling(target: &Path) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let suffix = COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = target
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("move");
    target.with_file_name(format!(".{name}.v1vid-tmp-{}-{suffix}", std::process::id()))
}

fn move_file(source: &Path, target: &Path) -> Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| Error::Other(format!("创建目录失败 {}: {error}", parent.display())))?;
    }
    let source_is_dir = fs::symlink_metadata(source)
        .map(|meta| meta.is_dir())
        .unwrap_or(false);
    match fs::rename(source, target) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::CrossesDevices => {
            let temp = temp_sibling(target);
            if source_is_dir {
                if let Err(error) = copy_dir_tree(source, &temp) {
                    let _ = fs::remove_dir_all(&temp);
                    return Err(error);
                }
                if let Err(error) = fs::rename(&temp, target) {
                    let _ = fs::remove_dir_all(&temp);
                    return Err(Error::Other(format!(
                        "移动目录失败 {} -> {}: {error}",
                        source.display(),
                        target.display()
                    )));
                }
                if let Err(error) = fs::remove_dir_all(source) {
                    return Err(Error::Other(format!(
                        "删除源目录失败 {}: {error}",
                        source.display()
                    )));
                }
                return Ok(());
            }
            if let Err(error) = fs::copy(source, &temp) {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "复制失败 {} -> {}: {error}",
                    source.display(),
                    target.display()
                )));
            }
            if let Err(error) = fs::rename(&temp, target) {
                let _ = fs::remove_file(&temp);
                return Err(Error::Other(format!(
                    "移动失败 {} -> {}: {error}",
                    source.display(),
                    target.display()
                )));
            }
            if let Err(error) = fs::remove_file(source) {
                return Err(Error::Other(format!(
                    "删除源文件失败 {}: {error}",
                    source.display()
                )));
            }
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

fn write_journal(directory: &Path, journal: &OrganizeJournal) -> Result<()> {
    fs::create_dir_all(directory)?;
    let target = journal_path(directory, &journal.id);
    let temporary = target.with_extension(format!("json.tmp-{}", std::process::id()));
    let bytes = serde_json::to_vec_pretty(journal)?;
    fs::write(&temporary, bytes)?;
    fs::rename(&temporary, &target)?;
    Ok(())
}

fn load_journal(path: &Path) -> Result<OrganizeJournal> {
    let bytes = fs::read(path)?;
    serde_json::from_slice(&bytes).map_err(Error::from)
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
    if journals.len() <= JOURNAL_KEEP {
        return;
    }
    let remove = journals.len() - JOURNAL_KEEP;
    for (path, _) in journals.into_iter().take(remove) {
        let _ = fs::remove_file(path);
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

type JournalParts = (
    Vec<JournalFile>,
    Vec<TrackPathMove>,
    Vec<AlbumKeyMove>,
    u64,
    Vec<String>,
    Vec<String>,
);

fn built_journal_parts(built: &BuiltPlan) -> JournalParts {
    if built.mode == OrganizeMode::File {
        debug_assert!(built.album_moves.is_empty());
    }
    let mut files = Vec::new();
    let mut tracks = Vec::new();
    let mut albums = Vec::new();
    for planned in &built.moves {
        for file in &planned.files {
            files.push(JournalFile {
                source: file.source.to_string_lossy().into_owned(),
                target: file.target.to_string_lossy().into_owned(),
                kind: file.kind.to_string(),
                copy: file.copy,
            });
        }
        tracks.extend(planned.tracks.iter().cloned());
    }
    for planned in &built.album_moves {
        files.push(JournalFile {
            source: planned.source_dir.to_string_lossy().into_owned(),
            target: planned.target_dir.to_string_lossy().into_owned(),
            kind: "album".into(),
            copy: false,
        });
        tracks.extend(planned.tracks.iter().cloned());
        albums.push(planned.album.clone());
    }
    let bytes = built
        .public
        .entries
        .iter()
        .filter(|entry| entry.action == OrganizeAction::Move)
        .map(|entry| entry.bytes)
        .fold(0u64, u64::saturating_add);
    (
        files,
        tracks,
        albums,
        bytes,
        built.cleanup_dirs.clone(),
        built.rollback_cleanup_dirs.clone(),
    )
}

/// Background apply/rollback worker shared by the daemon and status polls.
pub struct OrganizeJob {
    running: AtomicBool,
    status: Mutex<OrganizeStatus>,
    journal_dir: PathBuf,
}

impl OrganizeJob {
    pub fn new() -> Arc<Self> {
        let journal_dir = paths::organize_journal_dir();
        let (last_journal, rollback_journal) = journal_summaries(&journal_dir);
        Arc::new(Self {
            running: AtomicBool::new(false),
            status: Mutex::new(OrganizeStatus {
                last_journal,
                rollback_journal,
                ..OrganizeStatus::default()
            }),
            journal_dir,
        })
    }

    pub fn running(&self) -> bool {
        self.running.load(Ordering::Acquire)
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

        let id = new_journal_id(&self.journal_dir);
        let created_at = now_secs();
        let (files, tracks, albums, bytes, cleanup_dirs, rollback_cleanup_dirs) =
            built_journal_parts(&built);
        let journal = OrganizeJournal {
            id: id.clone(),
            created_at,
            updated_at: created_at,
            state: "applying".into(),
            files,
            tracks,
            albums,
            bytes,
            error: None,
            warnings: Vec::new(),
            cleanup_dirs,
            rollback_cleanup_dirs,
        };

        if let Err(error) = write_journal(&self.journal_dir, &journal) {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| status.last_error = Some(error.to_string()));
            return false;
        }

        let total = journal.files.len();
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                operation: Some("apply".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(id.clone()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let result = run_apply(&db, Some(&player), &job.journal_dir, &journal);
                job.running.store(false, Ordering::Release);
                match result {
                    Ok(()) => job.update_status(|status| {
                        status.running = false;
                        status.operation = None;
                        status.current = None;
                    }),
                    Err(error) => {
                        tracing::warn!("organize apply: {error}");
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
                prune_journals(&job.journal_dir);
            });

        if let Err(error) = spawned {
            self.running.store(false, Ordering::Release);
            self.update_status(|status| {
                status.running = false;
                status.last_error = Some(error.to_string());
            });
            return false;
        }
        true
    }

    pub(crate) fn start_rollback(
        self: &Arc<Self>,
        db: Arc<Db>,
        player: Arc<Player>,
        requested_id: Option<String>,
    ) -> Result<bool> {
        if self
            .running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(false);
        }

        let journals = scan_journals(&self.journal_dir);
        let selected = match requested_id {
            Some(id) => journals.into_iter().find(|(_, journal)| journal.id == id),
            None => journals.into_iter().rev().find(|(_, journal)| {
                matches!(
                    journal.state.as_str(),
                    "applied" | "applying" | "rolling_back"
                )
            }),
        };
        let Some((path, mut journal)) = selected else {
            self.running.store(false, Ordering::Release);
            return Err(Error::Other("没有可回滚的文件移动日志".into()));
        };

        journal.state = "rolling_back".into();
        journal.updated_at = now_secs();
        journal.error = None;
        if let Err(error) = write_journal(&self.journal_dir, &journal) {
            self.running.store(false, Ordering::Release);
            return Err(error);
        }

        let id = journal.id.clone();
        let total = journal.files.len();
        self.update_status(|status| {
            *status = OrganizeStatus {
                running: true,
                operation: Some("rollback".into()),
                total,
                done: 0,
                moved: 0,
                errors: 0,
                current: None,
                last_error: None,
                journal_id: Some(id.clone()),
                last_journal: status.last_journal.clone(),
                rollback_journal: status.rollback_journal.clone(),
            };
        });

        let job = self.clone();
        let spawned = std::thread::Builder::new()
            .name("v1vid-organize".into())
            .spawn(move || {
                let result = run_rollback(&db, Some(&player), &path, &journal, Some(&job));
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

fn restore_files(journal: &OrganizeJournal, job: Option<&OrganizeJob>) -> Result<usize> {
    let mut restored = 0usize;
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
                fs::remove_file(target)?;
                restored += 1;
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
            return Err(Error::Other(format!(
                "回滚冲突：源和目标同时存在：{} / {}",
                source.display(),
                target.display()
            )));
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
    Ok(restored)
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
    for path_move in &journal.tracks {
        if invert {
            path_map.insert(path_move.new_path.clone(), path_move.old_path.clone());
        } else {
            path_map.insert(path_move.old_path.clone(), path_move.new_path.clone());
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
        player.relocate_paths(&path_map, &media_map)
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
        db.relocate_paths(&journal.tracks, &journal.audio_moves())?;
        Ok(Vec::new())
    } else {
        let (_, warnings) = db.relocate_album_paths(&journal.tracks, &journal.albums, false)?;
        Ok(warnings)
    }
}

fn db_restore_journal(db: &Db, journal: &OrganizeJournal) -> Result<Vec<String>> {
    let inverse = inverse_moves(db, journal)?;
    if journal.albums.is_empty() {
        if !inverse.is_empty() {
            db.relocate_paths(&inverse, &inverse_audio_moves(journal))?;
        }
        Ok(Vec::new())
    } else {
        let (_, warnings) = db.relocate_album_paths(&inverse, &journal.albums, true)?;
        Ok(warnings)
    }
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
        let error = Error::Other("请先停止播放再移动文件".into());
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
            let restore = restore_files(journal, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if restore.is_ok() {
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

    // Stage 2: update all DB path references atomically.
    match db_apply_journal(db, journal) {
        Ok(warnings) => saved.warnings = warnings,
        Err(error) => {
            let restore = restore_files(journal, job);
            saved.updated_at = now_secs();
            saved.error = Some(error.to_string());
            if restore.is_ok() {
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
        let file_restore = restore_files(journal, job);
        saved.updated_at = now_secs();
        saved.error = Some(error.to_string());
        if db_restore.is_ok() && file_restore.is_ok() {
            saved.state = "rolled_back".into();
        }
        let _ = write_journal(journal_dir, &saved);
        if let Err(restore_error) = db_restore {
            return Err(Error::Other(format!(
                "{error}; 恢复数据库失败：{restore_error}"
            )));
        }
        return match file_restore {
            Ok(_) => Err(error),
            Err(restore_error) => Err(Error::Other(format!(
                "{error}; 恢复文件失败：{restore_error}"
            ))),
        };
    }

    for directory in &journal.cleanup_dirs {
        let path = Path::new(directory);
        if path.is_dir() {
            let _ = remove_empty_dir_tree(path);
        }
    }

    saved.state = "applied".into();
    saved.updated_at = now_secs();
    saved.error = None;
    write_journal(journal_dir, &saved)?;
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

        // Reverse order: move files back, then revert DB references, then the
        // stopped queue. Every step checks current existence so a retry after
        // an interrupted rollback resumes safely.
        restore_files(journal, job)?;
        let warnings = db_restore_journal(db, journal)?;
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
        let (files, tracks, albums, bytes, cleanup_dirs, rollback_cleanup_dirs) =
            built_journal_parts(built);
        OrganizeJournal {
            id: id.into(),
            created_at: 1,
            updated_at: 1,
            state: "applying".into(),
            files,
            tracks,
            albums,
            bytes,
            error: None,
            warnings: Vec::new(),
            cleanup_dirs,
            rollback_cleanup_dirs,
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
    fn stale_mixed_cue_and_active_playback_are_not_moved() {
        let base = temp_root("skip");
        let root = base.join("music");
        fs::create_dir_all(&root).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let file = root.join("song.flac");
        fs::write(&file, b"audio").unwrap();
        let track = add_track(&db, &file, "Song", None);
        set_model_class(&db, &track, VocalClass::Vocal);
        // Make the model result stale by changing the tracks mtime.
        let mut stale_track = track.clone();
        stale_track.mtime = track.mtime + 1;
        db.upsert_track(&stale_track).unwrap();

        let built = build_plan(
            &db,
            std::slice::from_ref(&root),
            PlaybackStatus::Stopped,
            None,
        )
        .unwrap();
        assert_eq!(built.public.summary.movable, 0);
        assert_eq!(built.public.entries[0].action, OrganizeAction::Skip);
        assert!(
            built.public.entries[0]
                .reason
                .as_deref()
                .unwrap()
                .contains("过期")
        );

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
        assert!(built.moves.is_empty());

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
        fs::write(&vocal_song, b"vocal").unwrap();
        fs::write(&inst_song, b"inst").unwrap();
        let vocal_track = add_track(&db, &vocal_song, "Vocal", None);
        let inst_track = add_track(&db, &inst_song, "Inst", None);
        set_model_class(&db, &vocal_track, VocalClass::Vocal);
        set_model_class(&db, &inst_track, VocalClass::Instrumental);

        let media = cue_album.join("album.wv");
        fs::write(&media, b"wavpack-data").unwrap();
        fs::write(
            cue_album.join("album.cue"),
            "FILE \"album.wv\" WAVE\n  TRACK 01 AUDIO\n    TITLE \"One\"\n    INDEX 01 00:00:00\n  TRACK 02 AUDIO\n    TITLE \"Two\"\n    INDEX 01 01:00:00\n",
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
        assert!(target.join("album.wv").is_file());
        assert!(target.join("album.cue").is_file());
        assert!(target.join("album.lrc").is_file());
        assert!(!cue_album.exists());
        let new_media = target.join("album.wv").to_string_lossy().into_owned();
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
        fs::write(&vocal_song, b"vocal-audio").unwrap();
        fs::write(&inst_song, b"inst-audio").unwrap();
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
        fs::write(&vocal_song, b"vocal").unwrap();
        fs::write(&inst_song, b"inst").unwrap();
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
    fn pure_instrumental_album_renames_to_instrumental_and_rolls_back() {
        let base = temp_root("instrumental-rename");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();

        let song1 = album.join("01.flac");
        let song2 = album.join("02.flac");
        let cover = album.join("cover.jpg");
        fs::write(&song1, b"one").unwrap();
        fs::write(&song2, b"two").unwrap();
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
        fs::write(&settled_song, b"settled").unwrap();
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
            fs::write(song, b"audio").unwrap();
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
}
