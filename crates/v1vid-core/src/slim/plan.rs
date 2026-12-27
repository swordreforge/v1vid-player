//! Dry-run planning and token generation for library slimming.

use std::collections::HashSet;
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

use super::SlimPaths;
use super::hash::{FileVersion, file_version, sha256_file, sha256_str};
use super::journal;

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
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltSlimPlan {
    pub public: SlimPlan,
    pub operation_id: String,
    pub quarantine_root: PathBuf,
    pub entries: Vec<BuiltSlimEntry>,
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

fn plan_token(plan: &SlimPlan, operation_id: &str, entries: &[BuiltSlimEntry]) -> String {
    let mut canonical = String::new();
    canonical.push_str("v1vid-slim-plan-v1\0");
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
    }
    sha256_str(&canonical)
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
        if db.get_track_by_path(keeper_path)?.is_none() {
            conflict(
                &mut conflicts,
                keeper_path,
                "keeper_track_missing",
                "保留项已不在曲库中",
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
        });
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
        })
        .collect();
    let summary = SlimPlanSummary {
        files: entries.len(),
        bytes: entries.iter().map(|entry| entry.size).sum(),
        conflicts: conflicts.len(),
        playlist_items: entries.iter().map(|entry| entry.playlist_items).sum(),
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
        plan.token = plan_token(&plan, &operation_id, &built_entries);
    }
    Ok(BuiltSlimPlan {
        public: plan,
        operation_id,
        quarantine_root: paths.quarantine_root.clone(),
        entries: built_entries,
    })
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
