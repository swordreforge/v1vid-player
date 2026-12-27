//! Dry-run planning and token generation for library slimming.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::api::dto::{
    SlimKind, SlimPlan, SlimPlanConflict, SlimPlanEntry, SlimPlanRequest, SlimPlanSummary,
    SlimResult,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::model::Track;
use crate::references::manifest::read_manifest_raw;
use crate::references::{
    AlbumReferenceEntry, AlbumReferenceManifest, ReferenceMetadata, manifest_path, relative_path,
    validate_virtual_path,
};

use super::SlimPaths;
use super::hash::{FileVersion, file_version, sha256_bytes, sha256_file, sha256_raw, sha256_str};
use super::identity::{fingerprint_identity, identity_for_kind};
use super::journal;

/// Album-reference manifest entry planned for one preserved removal.
#[derive(Debug, Clone)]
pub(crate) struct BuiltPreserve {
    pub manifest_path: PathBuf,
    pub album_dir: PathBuf,
    pub reference_id: String,
    pub reference: AlbumReferenceEntry,
    /// Absolute keeper path before relative conversion in the manifest.
    pub keeper_path: String,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltManifestChange {
    pub path: PathBuf,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltRepoint {
    pub manifest_path: PathBuf,
    pub reference_id: String,
    pub old_keeper: String,
    pub new_keeper: String,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltSlimEntry {
    pub remove: String,
    pub keeper: String,
    pub group_id: String,
    pub kind: SlimKind,
    pub size: u64,
    pub keeper_size: u64,
    pub remove_version: FileVersion,
    pub keeper_version: FileVersion,
    pub remove_hash: String,
    pub keeper_hash: String,
    pub quarantine_path: String,
    pub playlist_items: usize,
    pub preserve: Option<BuiltPreserve>,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltSlimPlan {
    pub public: SlimPlan,
    pub operation_id: String,
    pub quarantine_root: PathBuf,
    pub entries: Vec<BuiltSlimEntry>,
    pub manifests: Vec<BuiltManifestChange>,
    pub repoints: Vec<BuiltRepoint>,
}

fn conflict(
    conflicts: &mut Vec<SlimPlanConflict>,
    path: &str,
    code: &str,
    message: impl Into<String>,
) {
    conflicts.push(SlimPlanConflict {
        path: path.to_string(),
        code: code.into(),
        message: message.into(),
    });
}

fn path_key(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir().unwrap_or_default().join(path)
    };
    let mut existing = absolute.clone();
    let mut missing: Vec<OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(ToOwned::to_owned) else {
            break;
        };
        missing.push(name);
        if !existing.pop() {
            break;
        }
    }
    let mut normalized = fs::canonicalize(&existing).unwrap_or(existing);
    for component in missing.iter().rev() {
        normalized.push(component);
    }
    normalized
}

fn validate_quarantine_outside_roots(quarantine_root: &Path, roots: &[PathBuf]) -> Result<()> {
    let quarantine = path_key(quarantine_root);
    for root in roots {
        let root_key = path_key(root);
        if quarantine.starts_with(&root_key) || root_key.starts_with(&quarantine) {
            return Err(Error::Other(format!(
                "隔离目录不能与曲库根目录重叠：{} 与 {}",
                quarantine_root.display(),
                root.display()
            )));
        }
    }
    Ok(())
}

fn value_contains_path(value: &Value, path: &str) -> bool {
    match value {
        Value::String(text) => text == path,
        Value::Array(items) => items.iter().any(|item| value_contains_path(item, path)),
        Value::Object(map) => map.values().any(|item| value_contains_path(item, path)),
        _ => false,
    }
}

/// Conservative cross-module rollback guard: any non-rolled-back organize or
/// metadata journal mentioning the path blocks removing it until that older
/// operation is settled. Corrupt journals also block conservatively.
fn cross_journal_blocker(paths: &SlimPaths, path: &str) -> Option<(&'static str, String)> {
    for (kind, directory) in [
        ("organize_journal", &paths.organize_journal_dir),
        ("metadata_journal", &paths.metadata_journal_dir),
    ] {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        let mut files: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|candidate| {
                candidate.is_file()
                    && candidate.extension().and_then(|value| value.to_str()) == Some("json")
            })
            .collect();
        files.sort();
        for file in files {
            let bytes = match fs::read(&file) {
                Ok(bytes) => bytes,
                Err(_) => continue,
            };
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                return Some((kind, format!("日志不可读，保守阻止：{}", file.display())));
            };
            let state = value.get("state").and_then(Value::as_str).unwrap_or("");
            if state == "rolled_back" {
                continue;
            }
            if value_contains_path(&value, path) {
                let id = value
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("<unknown>");
                return Some((kind, format!("路径被未回滚日志 {id}（{state}）引用")));
            }
        }
    }
    None
}

fn safe_quarantine_name(path: &Path) -> String {
    let raw = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("audio");
    let cleaned: String = raw
        .chars()
        .map(|ch| {
            if ch.is_control() || matches!(ch, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
            {
                '_'
            } else {
                ch
            }
        })
        .collect();
    if cleaned.is_empty() {
        "audio".into()
    } else {
        cleaned
    }
}

fn version_tag(version: &FileVersion) -> String {
    let modified = match version.modified {
        None => "none".to_string(),
        Some(time) => match time.duration_since(UNIX_EPOCH) {
            Ok(duration) => format!("+{}.{}", duration.as_secs(), duration.subsec_nanos()),
            Err(error) => format!(
                "-{}.{}",
                error.duration().as_secs(),
                error.duration().subsec_nanos()
            ),
        },
    };
    format!("{}:{modified}", version.size)
}

fn file_stamp(path: &Path) -> Result<FileVersion> {
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| Error::Other(format!("无法读取文件状态 {}：{error}", path.display())))?;
    if metadata.file_type().is_symlink() {
        return Err(Error::Other(format!(
            "符号链接不在瘦身范围内：{}",
            path.display()
        )));
    }
    if !metadata.is_file() {
        return Err(Error::Other(format!("不是普通文件：{}", path.display())));
    }
    file_version(path)
}

fn entry_metadata_token(metadata: &ReferenceMetadata) -> String {
    let text = serde_json::json!({
        "title": metadata.title,
        "artist": metadata.artist,
        "album": metadata.album,
        "album_artist": metadata.album_artist,
        "track_no": metadata.track_no,
        "disc_no": metadata.disc_no,
        "year": metadata.year,
        "genre": metadata.genre,
        "codec": metadata.codec,
        "cover_path": metadata.cover_path,
    });
    sha256_str(&text.to_string())
}

fn plan_token(
    plan: &SlimPlan,
    operation_id: &str,
    entries: &[BuiltSlimEntry],
    manifests: &[BuiltManifestChange],
    repoints: &[BuiltRepoint],
) -> String {
    let mut canonical = String::new();
    canonical.push_str("v1vid-slim-plan-v2\0");
    canonical.push_str(&plan.revision.to_string());
    canonical.push('\0');
    canonical.push_str(operation_id);
    canonical.push('\0');
    canonical.push_str(&plan.quarantine_root);
    for entry in entries {
        canonical.push('\0');
        canonical.push_str(&entry.group_id);
        canonical.push('\0');
        canonical.push_str(entry.kind.as_str());
        canonical.push('\0');
        canonical.push_str(&entry.remove);
        canonical.push('\0');
        canonical.push_str(&entry.keeper);
        canonical.push('\0');
        canonical.push_str(&version_tag(&entry.remove_version));
        canonical.push('\0');
        canonical.push_str(&version_tag(&entry.keeper_version));
        canonical.push('\0');
        canonical.push_str(&entry.remove_hash);
        canonical.push('\0');
        canonical.push_str(&entry.keeper_hash);
        canonical.push('\0');
        canonical.push_str(&entry.quarantine_path);
        canonical.push('\0');
        canonical.push_str(if entry.preserve.is_some() { "1" } else { "0" });
        if let Some(preserve) = &entry.preserve {
            canonical.push('\0');
            canonical.push_str(&preserve.manifest_path.to_string_lossy());
            canonical.push('\0');
            canonical.push_str(&preserve.album_dir.to_string_lossy());
            canonical.push('\0');
            canonical.push_str(&preserve.reference_id);
            canonical.push('\0');
            canonical.push_str(&preserve.reference.path);
            canonical.push('\0');
            canonical.push_str(&preserve.reference.keeper);
            canonical.push('\0');
            canonical.push_str(&preserve.keeper_path);
            canonical.push('\0');
            canonical.push_str(&format!(
                "{}:{}:{}:{}",
                preserve.reference.identity.kind.as_u8(),
                preserve.reference.identity.algorithm.id(),
                preserve.reference.identity.duration_ms,
                preserve
                    .reference
                    .identity
                    .value
                    .iter()
                    .map(|byte| format!("{byte:02x}"))
                    .collect::<String>(),
            ));
            canonical.push('\0');
            canonical.push_str(&entry_metadata_token(&preserve.reference.metadata));
        }
    }
    for manifest in manifests {
        canonical.push('\0');
        canonical.push_str("manifest\0");
        canonical.push_str(&manifest.path.to_string_lossy());
        canonical.push('\0');
        match &manifest.before {
            Some(bytes) => {
                canonical.push_str("before\0");
                canonical.push_str(&bytes.len().to_string());
                canonical.push('\0');
                canonical.push_str(&sha256_raw(bytes));
            }
            None => canonical.push_str("absent"),
        }
        canonical.push('\0');
        canonical.push_str(&manifest.after.len().to_string());
        canonical.push('\0');
        canonical.push_str(&sha256_raw(&manifest.after));
    }
    for repoint in repoints {
        canonical.push('\0');
        canonical.push_str("repoint\0");
        canonical.push_str(&repoint.manifest_path.to_string_lossy());
        canonical.push('\0');
        canonical.push_str(&repoint.reference_id);
        canonical.push('\0');
        canonical.push_str(&repoint.old_keeper);
        canonical.push('\0');
        canonical.push_str(&repoint.new_keeper);
    }
    sha256_str(&canonical)
}

fn is_dsd_track(track: &Track) -> bool {
    let lower_path = track.path.to_ascii_lowercase();
    if lower_path.ends_with(".dsf") || lower_path.ends_with(".dff") || lower_path.ends_with(".dsd")
    {
        return true;
    }
    track.codec.as_deref().is_some_and(|codec| {
        let codec = codec.to_ascii_lowercase();
        codec.contains("dsd") || codec.contains("dsf") || codec.contains("dff")
    })
}

fn manifest_writable(path: &Path) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let parent_ok = fs::symlink_metadata(parent).is_ok_and(|metadata| {
        metadata.is_dir()
            && !metadata.file_type().is_symlink()
            && !metadata.permissions().readonly()
    });
    if !parent_ok {
        return false;
    }
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            metadata.is_file()
                && !metadata.file_type().is_symlink()
                && !metadata.permissions().readonly()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

fn load_manifest_for_update(
    path: &Path,
) -> std::result::Result<(Option<Vec<u8>>, AlbumReferenceManifest), String> {
    let before = read_manifest_raw(path).map_err(|error| error.to_string())?;
    let manifest = match &before {
        Some(bytes) => AlbumReferenceManifest::from_bytes(bytes)
            .map_err(|error| format!("专辑引用清单格式无效：{error}"))?,
        None => AlbumReferenceManifest::default(),
    };
    manifest.validate().map_err(|error| error.to_string())?;
    Ok((before, manifest))
}

fn canonical_in_roots(roots: &[PathBuf], path: &Path) -> bool {
    let Ok(canonical) = fs::canonicalize(path) else {
        return false;
    };
    let canonical_roots: Vec<PathBuf> = roots
        .iter()
        .filter_map(|root| fs::canonicalize(root).ok())
        .collect();
    !canonical_roots.is_empty()
        && canonical_roots
            .iter()
            .any(|root| canonical.starts_with(root) && canonical != *root)
}

fn generate_reference_id(
    seed: &str,
    existing: &HashSet<[u8; 16]>,
    planned: &mut HashSet<[u8; 16]>,
) -> [u8; 16] {
    for attempt in 0..1024u32 {
        let digest = sha256_bytes(&format!("{seed}\0{attempt}"));
        let mut id = [0u8; 16];
        id.copy_from_slice(&digest[..16]);
        if id.iter().all(|byte| *byte == 0) {
            id[15] = 1;
        }
        if !existing.contains(&id) && planned.insert(id) {
            return id;
        }
    }
    // Extremely unlikely; derive from seed bytes without looping forever.
    let digest = sha256_bytes(seed);
    let mut id = [0u8; 16];
    id.copy_from_slice(&digest[..16]);
    if id.iter().all(|byte| *byte == 0) {
        id[15] = 1;
    }
    planned.insert(id);
    id
}

fn hex_id(id: &[u8; 16]) -> String {
    let mut text = String::with_capacity(32);
    for byte in id {
        text.push_str(&format!("{byte:02x}"));
    }
    text
}

pub(crate) fn build_plan(
    result: &SlimResult,
    db: &Db,
    paths: &SlimPaths,
    roots: &[PathBuf],
    request: &SlimPlanRequest,
    current_revision: u64,
) -> Result<BuiltSlimPlan> {
    if result.revision != current_revision {
        return Err(Error::Other(
            "曲库在分析后已发生变化，请重新运行曲库瘦身分析".into(),
        ));
    }
    if request.removals.is_empty() {
        return Err(Error::Other("没有选择要移出的文件".into()));
    }
    validate_quarantine_outside_roots(&paths.quarantine_root, roots)?;
    let operation_id = journal::new_journal_id(&paths.journal_dir);
    let quarantine_dir = paths.quarantine_root.join(&operation_id);
    let now = journal::now_secs();

    let mut conflicts: Vec<SlimPlanConflict> = Vec::new();
    let mut removal_set: HashSet<String> = HashSet::new();
    for removal in &request.removals {
        if !removal_set.insert(removal.remove.clone()) {
            conflict(
                &mut conflicts,
                &removal.remove,
                "duplicate_removal",
                "同一路径被重复选择移出",
            );
        }
    }
    for removal in &request.removals {
        if removal.remove == removal.keeper {
            conflict(
                &mut conflicts,
                &removal.remove,
                "keeper_is_removal",
                "保留项不能同时作为移出项",
            );
        }
        if removal_set.contains(&removal.keeper) {
            conflict(
                &mut conflicts,
                &removal.keeper,
                "keeper_selected_for_removal",
                "保留项也被其他条目选择移出",
            );
        }
    }

    let mut planned_ids: HashSet<[u8; 16]> = HashSet::new();
    let mut planned_virtual_paths: HashMap<PathBuf, HashSet<String>> = HashMap::new();
    let mut built_entries: Vec<BuiltSlimEntry> = Vec::new();
    for removal in &request.removals {
        let remove_path = removal.remove.as_str();
        let keeper_path = removal.keeper.as_str();
        let Some(group) = result.groups.iter().find(|group| {
            group.entries.iter().any(|entry| entry.path == remove_path)
                && group.entries.iter().any(|entry| entry.path == keeper_path)
        }) else {
            conflict(
                &mut conflicts,
                remove_path,
                "not_in_analysis_group",
                "移出项与保留项不在同一个分析分组中，请重新分析",
            );
            continue;
        };
        if !matches!(
            group.kind,
            SlimKind::ExactFile
                | SlimKind::AudioIdentical
                | SlimKind::SameSongVariant
                | SlimKind::CrossAlbum
        ) {
            conflict(
                &mut conflicts,
                remove_path,
                "group_not_actionable",
                format!("分组类型 {} 仅供人工复核", group.kind.as_str()),
            );
            continue;
        }
        if !group.conflicts.is_empty() {
            conflict(
                &mut conflicts,
                remove_path,
                "group_has_conflict",
                "该分组存在冲突证据，不能移出",
            );
            continue;
        }
        if group.entries.len() < 2 {
            conflict(
                &mut conflicts,
                remove_path,
                "group_too_small",
                "分组不足两个文件",
            );
            continue;
        }

        let Some(remove_track) = db.get_track_by_path(remove_path)? else {
            conflict(
                &mut conflicts,
                remove_path,
                "track_missing",
                "移出项已不在曲库中",
            );
            continue;
        };
        if remove_track.cue_span().is_some() || remove_track.media_path.is_some() {
            conflict(
                &mut conflicts,
                remove_path,
                "cue_not_supported",
                "CUE 虚拟曲目不在本阶段瘦身范围内",
            );
            continue;
        }
        if remove_track.is_reference() {
            conflict(
                &mut conflicts,
                remove_path,
                "reference_not_supported",
                "专辑引用虚拟曲目不能作为移出项",
            );
            continue;
        }
        let Some(keeper_track) = db.get_track_by_path(keeper_path)? else {
            conflict(
                &mut conflicts,
                keeper_path,
                "keeper_track_missing",
                "保留项已不在曲库中",
            );
            continue;
        };
        if keeper_track.cue_span().is_some() || keeper_track.media_path.is_some() {
            conflict(
                &mut conflicts,
                keeper_path,
                "keeper_cue_not_supported",
                "CUE 虚拟曲目不能作为保留项",
            );
            continue;
        }
        if keeper_track.is_reference() {
            conflict(
                &mut conflicts,
                keeper_path,
                "keeper_reference_not_supported",
                "专辑引用虚拟曲目不能作为保留项",
            );
            continue;
        }
        if let Some((kind, detail)) = cross_journal_blocker(paths, remove_path) {
            conflict(&mut conflicts, remove_path, kind, detail);
            continue;
        }

        let remove_abs = PathBuf::from(remove_path);
        let keeper_abs = PathBuf::from(keeper_path);
        let remove_version = match file_stamp(&remove_abs) {
            Ok(version) => version,
            Err(error) => {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "remove_unreadable",
                    error.to_string(),
                );
                continue;
            }
        };
        let keeper_version = match file_stamp(&keeper_abs) {
            Ok(version) => version,
            Err(error) => {
                conflict(
                    &mut conflicts,
                    keeper_path,
                    "keeper_unreadable",
                    error.to_string(),
                );
                continue;
            }
        };
        let no_cancel = || false;
        let remove_hash = match sha256_file(&remove_abs, &no_cancel) {
            Ok(Some(hash)) => hash,
            Ok(None) => {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "remove_hash_cancelled",
                    "计算移出项哈希被取消",
                );
                continue;
            }
            Err(error) => {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "remove_hash_failed",
                    error.to_string(),
                );
                continue;
            }
        };
        let keeper_hash = match sha256_file(&keeper_abs, &no_cancel) {
            Ok(Some(hash)) => hash,
            Ok(None) => {
                conflict(
                    &mut conflicts,
                    keeper_path,
                    "keeper_hash_cancelled",
                    "计算保留项哈希被取消",
                );
                continue;
            }
            Err(error) => {
                conflict(
                    &mut conflicts,
                    keeper_path,
                    "keeper_hash_failed",
                    error.to_string(),
                );
                continue;
            }
        };
        let quarantine_path = quarantine_dir
            .join(format!(
                "{:03}-{}",
                built_entries.len() + 1,
                safe_quarantine_name(&remove_abs)
            ))
            .to_string_lossy()
            .into_owned();
        if Path::new(&quarantine_path).exists() {
            conflict(
                &mut conflicts,
                remove_path,
                "quarantine_target_exists",
                "隔离目标已存在",
            );
            continue;
        }

        let mut preserve = None;
        if removal.preserve_album_entry {
            if is_dsd_track(&remove_track) || is_dsd_track(&keeper_track) {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_unsupported_format",
                    "DSD 文件不在专辑引用支持范围内",
                );
                continue;
            }
            let Some(album_dir) = remove_abs.parent().map(Path::to_path_buf) else {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_invalid_path",
                    "移出项没有专辑目录",
                );
                continue;
            };
            let Some(virtual_name) = remove_abs
                .file_name()
                .and_then(|name| name.to_str())
                .map(ToOwned::to_owned)
            else {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_invalid_path",
                    "虚拟曲目名称不是合法 UTF-8",
                );
                continue;
            };
            if let Err(error) = validate_virtual_path(&virtual_name) {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_invalid_path",
                    error.to_string(),
                );
                continue;
            }
            let (Ok(album_canonical), Ok(keeper_canonical)) =
                (fs::canonicalize(&album_dir), fs::canonicalize(&keeper_abs))
            else {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_invalid_path",
                    "无法规范化专辑目录或保留项路径",
                );
                continue;
            };
            let Some(keeper_dir) = keeper_canonical
                .parent()
                .and_then(|parent| fs::canonicalize(parent).ok())
            else {
                conflict(
                    &mut conflicts,
                    keeper_path,
                    "preserve_invalid_path",
                    "无法规范化保留项专辑目录",
                );
                continue;
            };
            if album_canonical == keeper_dir {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_same_album",
                    "同专辑内部重复不生成专辑引用",
                );
                continue;
            }
            if !canonical_in_roots(roots, &keeper_abs) {
                conflict(
                    &mut conflicts,
                    keeper_path,
                    "preserve_keeper_outside_root",
                    "保留项不在已配置的曲库根目录内",
                );
                continue;
            }
            let manifest_file = manifest_path(&album_dir);
            let existing_manifest = match load_manifest_for_update(&manifest_file) {
                Ok((_before, manifest)) => manifest,
                Err(detail) => {
                    conflict(
                        &mut conflicts,
                        remove_path,
                        "preserve_manifest_invalid",
                        detail,
                    );
                    continue;
                }
            };
            if !manifest_writable(&manifest_file) {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_manifest_unwritable",
                    format!("专辑引用清单不可写：{}", manifest_file.display()),
                );
                continue;
            }
            if existing_manifest
                .entries
                .iter()
                .any(|entry| entry.path == virtual_name)
                || planned_virtual_paths
                    .get(&manifest_file)
                    .is_some_and(|paths| paths.contains(&virtual_name))
            {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_virtual_collision",
                    "虚拟曲目路径已被清单中的其他引用占用",
                );
                continue;
            }
            let existing_ids: HashSet<[u8; 16]> = existing_manifest
                .entries
                .iter()
                .map(|entry| entry.id)
                .collect();
            let identity =
                match fingerprint_identity(&keeper_abs, keeper_track.duration_ms, &no_cancel) {
                    Ok(Some(identity)) => identity,
                    Ok(None) => {
                        conflict(
                            &mut conflicts,
                            keeper_path,
                            "preserve_identity_unavailable",
                            "计算保留项音频指纹被取消",
                        );
                        continue;
                    }
                    Err(error) => {
                        conflict(
                            &mut conflicts,
                            keeper_path,
                            "preserve_identity_unavailable",
                            error.to_string(),
                        );
                        continue;
                    }
                };
            let relative_keeper = match relative_path(&album_canonical, &keeper_canonical) {
                Ok(value) => value,
                Err(error) => {
                    conflict(
                        &mut conflicts,
                        remove_path,
                        "preserve_invalid_path",
                        error.to_string(),
                    );
                    continue;
                }
            };
            let reference_id = generate_reference_id(
                &format!("v1vid-album-ref-id-v1\0{operation_id}\0{remove_path}\0{keeper_path}"),
                &existing_ids,
                &mut planned_ids,
            );
            let metadata = ReferenceMetadata {
                title: remove_track.title.clone(),
                artist: remove_track.artist.clone(),
                album: remove_track.album.clone(),
                album_artist: remove_track.album_artist.clone(),
                track_no: remove_track.track_no,
                disc_no: remove_track.disc_no,
                year: remove_track.year,
                genre: remove_track.genre.clone(),
                codec: remove_track.codec.clone(),
                cover_path: remove_track.cover_path.clone(),
            };
            let reference = AlbumReferenceEntry {
                id: reference_id,
                path: virtual_name.clone(),
                keeper: relative_keeper,
                identity,
                metadata,
                created_at: now as i64,
                source_journal: Some(operation_id.clone()),
            };
            let mut check_manifest = existing_manifest.clone();
            if let Err(error) = check_manifest.upsert_entry(reference.clone()) {
                conflict(
                    &mut conflicts,
                    remove_path,
                    "preserve_manifest_invalid",
                    error.to_string(),
                );
                continue;
            }
            planned_virtual_paths
                .entry(manifest_file.clone())
                .or_default()
                .insert(virtual_name);
            preserve = Some(BuiltPreserve {
                manifest_path: manifest_file,
                album_dir,
                reference_id: hex_id(&reference_id),
                reference,
                keeper_path: keeper_path.to_string(),
            });
        }

        let playlist_items = db.slim_playlist_impact(&[remove_path.to_string()])?;
        built_entries.push(BuiltSlimEntry {
            remove: remove_path.to_string(),
            keeper: keeper_path.to_string(),
            group_id: group.id.clone(),
            kind: group.kind,
            size: remove_version.size,
            keeper_size: keeper_version.size,
            remove_version,
            keeper_version,
            remove_hash,
            keeper_hash,
            quarantine_path,
            playlist_items,
            preserve,
        });
    }

    // Protect any referenced keeper selected for removal. A same-plan
    // alternative keeper with identical audio identity can be repointed in
    // the same transaction; otherwise the plan blocks with keeper_referenced.
    let mut repoints: Vec<BuiltRepoint> = Vec::new();
    let references = db.list_track_references()?;
    for reference in references {
        if !removal_set.contains(&reference.keeper_path) {
            continue;
        }
        let mut candidates: HashSet<String> = HashSet::new();
        for entry in &built_entries {
            if removal_set.contains(&entry.keeper) || entry.keeper == reference.keeper_path {
                continue;
            }
            candidates.insert(entry.keeper.clone());
        }
        let mut matches: Vec<String> = Vec::new();
        for candidate in candidates {
            let Some(candidate_track) = db.get_track_by_path(&candidate)? else {
                continue;
            };
            match identity_for_kind(
                Path::new(&candidate),
                candidate_track.duration_ms,
                reference.identity.kind,
                &no_cancel_for_plan(),
            ) {
                Ok(Some(identity)) if identity == reference.identity => matches.push(candidate),
                _ => {}
            }
        }
        matches.sort();
        if matches.len() == 1 {
            repoints.push(BuiltRepoint {
                manifest_path: PathBuf::from(&reference.album_manifest),
                reference_id: reference.id.clone(),
                old_keeper: reference.keeper_path.clone(),
                new_keeper: matches[0].clone(),
            });
        } else {
            let detail = if matches.is_empty() {
                format!(
                    "引用的 keeper 被选择移出，且同计划中没有相同音频身份的替代保留项：{}",
                    reference.id
                )
            } else {
                format!(
                    "引用的 keeper 被选择移出，同计划中有多个相同音频身份的替代保留项：{}",
                    reference.id
                )
            };
            conflict(
                &mut conflicts,
                &reference.keeper_path,
                "keeper_referenced",
                detail,
            );
        }
    }

    // Build final manifest bytes grouped per album manifest (merging new
    // references and keeper repoints targeting the same file).
    let mut manifest_paths: BTreeMap<PathBuf, (Option<Vec<u8>>, AlbumReferenceManifest)> =
        BTreeMap::new();
    for entry in &built_entries {
        if let Some(preserve) = &entry.preserve
            && !manifest_paths.contains_key(&preserve.manifest_path)
        {
            match load_manifest_for_update(&preserve.manifest_path) {
                Ok((before, manifest)) => {
                    manifest_paths.insert(preserve.manifest_path.clone(), (before, manifest));
                }
                Err(detail) => conflict(
                    &mut conflicts,
                    &entry.remove,
                    "preserve_manifest_invalid",
                    detail,
                ),
            }
        }
    }
    for repoint in &repoints {
        if !manifest_paths.contains_key(&repoint.manifest_path) {
            match load_manifest_for_update(&repoint.manifest_path) {
                Ok((before, manifest)) => {
                    manifest_paths.insert(repoint.manifest_path.clone(), (before, manifest));
                }
                Err(detail) => conflict(
                    &mut conflicts,
                    &repoint.old_keeper,
                    "keeper_referenced",
                    format!("引用清单不可用，无法级联重指向：{detail}"),
                ),
            }
        }
    }
    let mut manifest_dirty: HashSet<PathBuf> = HashSet::new();
    for entry in &built_entries {
        let Some(preserve) = &entry.preserve else {
            continue;
        };
        let Some((_, manifest)) = manifest_paths.get_mut(&preserve.manifest_path) else {
            continue;
        };
        if let Err(error) = manifest.upsert_entry(preserve.reference.clone()) {
            conflict(
                &mut conflicts,
                &entry.remove,
                "preserve_manifest_invalid",
                error.to_string(),
            );
            continue;
        }
        manifest_dirty.insert(preserve.manifest_path.clone());
    }
    for repoint in &repoints {
        let Some((_, manifest)) = manifest_paths.get_mut(&repoint.manifest_path) else {
            continue;
        };
        let Some(entry) = manifest
            .entries
            .iter_mut()
            .find(|entry| entry.id_hex() == repoint.reference_id)
        else {
            conflict(
                &mut conflicts,
                &repoint.old_keeper,
                "keeper_referenced",
                format!("引用清单缺少待重指向条目：{}", repoint.reference_id),
            );
            continue;
        };
        let Some(manifest_dir) = repoint.manifest_path.parent() else {
            conflict(
                &mut conflicts,
                &repoint.old_keeper,
                "keeper_referenced",
                "引用清单没有专辑目录",
            );
            continue;
        };
        let manifest_dir =
            fs::canonicalize(manifest_dir).unwrap_or_else(|_| manifest_dir.to_path_buf());
        let new_keeper = match fs::canonicalize(&repoint.new_keeper) {
            Ok(value) => value,
            Err(error) => {
                conflict(
                    &mut conflicts,
                    &repoint.old_keeper,
                    "keeper_referenced",
                    format!("替代保留项不可读：{error}"),
                );
                continue;
            }
        };
        match relative_path(&manifest_dir, &new_keeper) {
            Ok(relative) => {
                entry.keeper = relative;
                manifest_dirty.insert(repoint.manifest_path.clone());
            }
            Err(error) => conflict(
                &mut conflicts,
                &repoint.old_keeper,
                "keeper_referenced",
                error.to_string(),
            ),
        }
    }
    let mut manifests: Vec<BuiltManifestChange> = Vec::new();
    for (path, (before, mut manifest)) in manifest_paths {
        if !manifest_dirty.contains(&path) {
            continue;
        }
        manifest.updated_at = now as i64;
        if let Err(error) = manifest.validate() {
            conflict(
                &mut conflicts,
                &path.to_string_lossy(),
                "preserve_manifest_invalid",
                error.to_string(),
            );
            continue;
        }
        match manifest.to_bytes() {
            Ok(after) => manifests.push(BuiltManifestChange {
                path,
                before,
                after,
            }),
            Err(error) => conflict(
                &mut conflicts,
                &path.to_string_lossy(),
                "preserve_manifest_invalid",
                error.to_string(),
            ),
        }
    }

    let entries: Vec<SlimPlanEntry> = built_entries
        .iter()
        .map(|entry| SlimPlanEntry {
            remove: entry.remove.clone(),
            keeper: entry.keeper.clone(),
            group_id: entry.group_id.clone(),
            kind: entry.kind,
            size: entry.size,
            keeper_size: entry.keeper_size,
            hash: entry.remove_hash.clone(),
            keeper_hash: entry.keeper_hash.clone(),
            quarantine_path: entry.quarantine_path.clone(),
            playlist_items: entry.playlist_items,
            preserve_album_entry: entry.preserve.is_some(),
            album_manifest: entry
                .preserve
                .as_ref()
                .map(|preserve| preserve.manifest_path.to_string_lossy().into_owned()),
            reference_id: entry
                .preserve
                .as_ref()
                .map(|preserve| preserve.reference_id.clone()),
            manifest_exists: entry
                .preserve
                .as_ref()
                .is_some_and(|preserve| preserve.manifest_path.exists()),
        })
        .collect();
    let summary = SlimPlanSummary {
        files: entries.len(),
        bytes: entries.iter().map(|entry| entry.size).sum(),
        conflicts: conflicts.len(),
        playlist_items: entries.iter().map(|entry| entry.playlist_items).sum(),
        preserve_entries: entries
            .iter()
            .filter(|entry| entry.preserve_album_entry)
            .count(),
        manifest_updates: manifests.len(),
    };
    let mut plan = SlimPlan {
        revision: current_revision,
        token: String::new(),
        entries,
        conflicts,
        summary,
        quarantine_root: paths.quarantine_root.to_string_lossy().into_owned(),
    };
    if plan.conflicts.is_empty() && !built_entries.is_empty() {
        plan.token = plan_token(&plan, &operation_id, &built_entries, &manifests, &repoints);
    }
    Ok(BuiltSlimPlan {
        public: plan,
        operation_id,
        quarantine_root: paths.quarantine_root.clone(),
        entries: built_entries,
        manifests,
        repoints,
    })
}

fn no_cancel_for_plan() -> impl Fn() -> bool + Sync {
    || false
}

pub(crate) fn validate_revalidated_plan(
    plan: &BuiltSlimPlan,
    paths: &SlimPaths,
    roots: &[PathBuf],
    current_revision: u64,
) -> std::result::Result<(), String> {
    if !plan.public.conflicts.is_empty() {
        return Err("计划存在冲突，不能移出".into());
    }
    if plan.entries.is_empty() || plan.public.token.is_empty() {
        return Err("计划为空或缺少 token".into());
    }
    if plan.public.revision != current_revision {
        return Err("曲库在计划后已发生变化，请重新生成计划".into());
    }
    if plan.quarantine_root != paths.quarantine_root {
        return Err("隔离目录配置已变化，请重新生成计划".into());
    }
    if validate_quarantine_outside_roots(&plan.quarantine_root, roots).is_err() {
        return Err("隔离目录与曲库根目录重叠，拒绝移出".into());
    }
    for manifest in &plan.manifests {
        let current = read_manifest_raw(&manifest.path)
            .map_err(|error| format!("专辑引用清单不可读：{}：{error}", manifest.path.display()))?;
        if current != manifest.before {
            return Err(format!(
                "专辑引用清单在计划后发生变化，请重新生成计划：{}",
                manifest.path.display()
            ));
        }
        if !manifest_writable(&manifest.path) {
            return Err(format!("专辑引用清单不可写：{}", manifest.path.display()));
        }
    }
    let mut removals = HashSet::new();
    for entry in &plan.entries {
        if !removals.insert(entry.remove.as_str()) {
            return Err(format!("计划包含重复移出路径：{}", entry.remove));
        }
        if removals.contains(entry.keeper.as_str()) {
            return Err(format!("保留项同时被移出：{}", entry.keeper));
        }
        for other in &plan.entries {
            if other.remove == entry.keeper {
                return Err(format!("保留项同时被移出：{}", entry.keeper));
            }
        }
        if let Some((kind, detail)) = cross_journal_blocker(paths, &entry.remove) {
            return Err(format!("{}（{}）", detail, kind));
        }
    }
    Ok(())
}
