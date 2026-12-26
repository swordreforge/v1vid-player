//! Inventory and dry-run planning for metadata completion.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::album::album_dir_for_media;
use crate::api::dto::{
    MetadataAction, MetadataCandidate, MetadataCoverPlan, MetadataField, MetadataFieldChange,
    MetadataFilePlan, MetadataInventory, MetadataInventoryFieldCounts, MetadataInventoryFolder,
    MetadataPlan, MetadataPlanEntry, MetadataPlanOptions, MetadataSource, MetadataSummary,
};
use crate::db::Db;
use crate::error::Result;
use crate::metadata::matching::{LocalAlignFile, align, discography_match, score_candidate};
use crate::metadata::normalize::{
    ContextFile, album_context, base_title, build_queries, clean_title, is_cjk, is_compilation_dir,
    parse_and_clean, sim,
};
use crate::metadata::probe::{ProbedFile, probe_file};
use crate::metadata::providers::{AlbumCandidate, CandidateTrack, OnlineClient, acoustid_lookup};
use crate::metadata::util::{hash_bytes, hash_file, hash_str};
use crate::model::Track;
use crate::parallel::parallel_map_progress;

mod finalize;
mod local;
mod online;
mod probe;
#[cfg(test)]
mod tests;

use finalize::*;
use local::*;
use online::*;
use probe::*;

pub(crate) use local::image_mime;

const METADATA_PROBE_WORKERS: usize = 8;

const METADATA_HASH_WORKERS: usize = 8;

#[derive(Debug, Clone)]
pub(crate) struct PlannedCover {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub source: String,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedFile {
    pub path: String,
    pub format: String,
    pub before_size: u64,
    pub before_mtime: i64,
    pub before_hash: String,
    pub changes: Vec<MetadataFieldChange>,
    pub cover: Option<PlannedCover>,
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedSidecar {
    pub path: String,
    pub bytes: Vec<u8>,
    pub source: String,
    pub hash: String,
}

#[derive(Debug, Clone)]
pub(crate) struct PlannedFolder {
    pub folder: String,
    pub files: Vec<PlannedFile>,
    pub sidecar: Option<PlannedSidecar>,
}

#[derive(Debug, Clone)]
pub(crate) struct BuiltMetadataPlan {
    pub public: MetadataPlan,
    pub folders: Vec<PlannedFolder>,
}

/// Progress event for long inventory/plan jobs. `fraction` is overall work in
/// `0..=1`; `stage_done/stage_total` describe the current visible stage.
#[derive(Debug, Clone)]
pub(crate) struct ProgressUpdate {
    pub done: usize,
    pub total: usize,
    pub stage_done: usize,
    pub stage_total: usize,
    pub current: String,
}

impl ProgressUpdate {
    fn new(
        done: usize,
        total: usize,
        stage_done: usize,
        stage_total: usize,
        current: String,
    ) -> Self {
        Self {
            done,
            total,
            stage_done,
            stage_total,
            current,
        }
    }
}

/// Read-only local audit of tag/cover gaps.
pub fn inventory(db: &Db, roots: &[PathBuf], only: Option<&str>) -> Result<MetadataInventory> {
    inventory_with_progress(db, roots, only, &mut |_| {})
}

pub(crate) fn inventory_with_progress(
    db: &Db,
    roots: &[PathBuf],
    only: Option<&str>,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> Result<MetadataInventory> {
    progress(ProgressUpdate::new(0, 0, 0, 1, "读取曲库…".into()));
    let groups = collect_groups(db, only)?;
    let mut result = MetadataInventory::default();
    let mut skipped = Vec::new();
    let _ = roots;
    let total = groups.len();
    progress(ProgressUpdate::new(
        0,
        total,
        0,
        1,
        format!("准备盘点 {total} 个目录"),
    ));
    let probe_results = probe_all_groups(
        &groups,
        &mut |done_groups, total_groups, done_files, total_files| {
            progress(ProgressUpdate::new(
                0,
                total_groups,
                done_files,
                total_files.max(1),
                format!(
                    "并行盘点标签与封面 {done_files}/{total_files}（{done_groups}/{total_groups} 个目录）"
                ),
            ));
        },
    );
    for (index, group) in groups.iter().enumerate() {
        let folder_name = group_label(group);
        progress(ProgressUpdate::new(
            index,
            total,
            0,
            1,
            format!("统计盘点 {}/{}：{folder_name}", index + 1, total),
        ));
        if group.cue {
            skipped.push(format!("{}: cue_span_unsupported", group.key));
        }
        let probe = &probe_results[index];
        skipped.extend(probe.skipped.iter().cloned());
        let probed = &probe.probed;
        if probed.is_empty() {
            if !skipped
                .iter()
                .any(|item| item.starts_with(&format!("{}:", group.key)))
            {
                skipped.push(format!("{}: no_readable_audio", group.key));
            }
            continue;
        }
        let mut missing = MetadataInventoryFieldCounts::default();
        let mut writable = false;
        for file in probed {
            writable |= file.writable && !group.cue;
            if file.missing(MetadataField::Title) {
                missing.title += 1;
            }
            if file.missing(MetadataField::Artist) {
                missing.artist += 1;
            }
            if file.missing(MetadataField::Album) {
                missing.album += 1;
            }
            if file.missing(MetadataField::AlbumArtist) {
                missing.album_artist += 1;
            }
            if file.missing(MetadataField::TrackNo) {
                missing.track_no += 1;
            }
            if file.missing(MetadataField::DiscNo) {
                missing.disc_no += 1;
            }
            if file.missing(MetadataField::Year) {
                missing.year += 1;
            }
            if file.missing(MetadataField::Genre) {
                missing.genre += 1;
            }
            if file.missing(MetadataField::Cover) {
                missing.cover += 1;
            }
        }
        result.missing.add(&missing);
        result.files += probed.len();
        result.folders_detail.push(MetadataInventoryFolder {
            folder: group.key.clone(),
            files: probed.len(),
            missing,
            writable,
            skip_reason_code: group.cue.then(|| "cue_span_unsupported".to_string()),
            skip_reason: group
                .cue
                .then(|| "CUE 虚拟曲目共享媒体文件：仅只读盘点显示，不写音频标签".to_string()),
        });
    }
    progress(ProgressUpdate::new(total, total, 1, 1, "盘点完成".into()));
    result.folders = result.folders_detail.len();
    result.skipped = skipped;
    Ok(result)
}

fn compute_token(
    options: &MetadataPlanOptions,
    entries: &[MetadataPlanEntry],
    folders: &[PlannedFolder],
) -> String {
    let mut text = serde_json::to_string(options).unwrap_or_default();
    text.push('\n');
    text.push_str(&serde_json::to_string(entries).unwrap_or_default());
    for folder in folders {
        text.push_str(&format!("\nfolder:{}", folder.folder));
        for file in &folder.files {
            text.push_str(&format!(
                "|file:{}:{}:{}:{}:{}",
                file.path, file.format, file.before_size, file.before_mtime, file.before_hash
            ));
            if let Some(cover) = &file.cover {
                text.push_str(&format!("|cover:{}", cover.hash));
            }
        }
        if let Some(sidecar) = &folder.sidecar {
            text.push_str(&format!("|sidecar:{}:{}", sidecar.path, sidecar.hash));
        }
    }
    hash_str(&text)
}

#[cfg(test)]
pub(crate) fn build_plan(
    db: &Db,
    roots: &[PathBuf],
    options: &MetadataPlanOptions,
    client: Option<&OnlineClient>,
) -> Result<BuiltMetadataPlan> {
    build_plan_with_progress(db, roots, options, client, &mut |_| {})
}

pub(crate) fn build_plan_with_progress(
    db: &Db,
    roots: &[PathBuf],
    options: &MetadataPlanOptions,
    client: Option<&OnlineClient>,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> Result<BuiltMetadataPlan> {
    progress(ProgressUpdate::new(0, 0, 0, 1, "读取曲库…".into()));
    let groups = collect_groups(db, options.only.as_deref())?;
    let total = groups.len();
    progress(ProgressUpdate::new(
        0,
        total,
        0,
        1,
        format!("准备处理 {total} 个目录"),
    ));
    let sources = options.effective_sources();
    let online_sources: Vec<MetadataSource> = sources
        .into_iter()
        .filter(|source| *source != MetadataSource::Local)
        .collect();
    let mut entries = Vec::new();
    let mut folders = Vec::new();
    let probe_results = probe_all_groups(
        &groups,
        &mut |done_groups, total_groups, done_files, total_files| {
            progress(ProgressUpdate::new(
                0,
                total_groups,
                done_files,
                total_files.max(1),
                format!(
                    "并行读取标签 {done_files}/{total_files}（{done_groups}/{total_groups} 个目录）"
                ),
            ));
        },
    );
    for (index, group) in groups.iter().enumerate() {
        let folder_name = group_label(group);
        progress(ProgressUpdate::new(
            index,
            total,
            0,
            1,
            format!("处理目录 {}/{}：{}", index + 1, total, folder_name),
        ));
        let probe = &probe_results[index];
        if probe.probed.is_empty() {
            entries.push(MetadataPlanEntry {
                folder: group.key.clone(),
                action: MetadataAction::Skip,
                source: None,
                score: None,
                candidate: None,
                files: Vec::new(),
                reason: Some(if probe.skipped.is_empty() {
                    "没有可读取的音频文件".into()
                } else {
                    probe.skipped.join("; ")
                }),
                reason_code: Some("no_readable_audio".into()),
                warnings: Vec::new(),
            });
            progress(ProgressUpdate::new(
                index + 1,
                total,
                1,
                1,
                format!("完成 {}/{}：{}", index + 1, total, folder_name),
            ));
            continue;
        }
        let (mut entry, planned) = {
            let mut sub = |update: ProgressUpdate| {
                progress(ProgressUpdate::new(
                    index,
                    total,
                    update.stage_done,
                    update.stage_total,
                    format!("[{}] {} · {folder_name}", index + 1, update.current),
                ));
            };
            finalize_entry(
                group,
                &probe.probed,
                options,
                roots,
                client,
                &online_sources,
                group.cue,
                &mut sub,
            )?
        };
        if !probe.skipped.is_empty() {
            entry.warnings.extend(probe.skipped.iter().cloned());
        }
        entries.push(entry);
        if let Some(folder) = planned {
            folders.push(folder);
        }
        progress(ProgressUpdate::new(
            index + 1,
            total,
            total.max(1),
            total.max(1),
            format!("完成 {}/{}：{}", index + 1, total, folder_name),
        ));
    }
    let hash_targets: Vec<(usize, usize, String)> = folders
        .iter()
        .enumerate()
        .flat_map(|(folder_index, folder)| {
            folder
                .files
                .iter()
                .enumerate()
                .map(move |(file_index, file)| (folder_index, file_index, file.path.clone()))
        })
        .collect();
    if !hash_targets.is_empty() {
        let hash_total = hash_targets.len();
        let overall_done = total;
        progress(ProgressUpdate::new(
            overall_done,
            total.max(1),
            0,
            hash_total,
            format!("并行计算写入前哈希 0/{hash_total}"),
        ));
        let mut completed_hashes = 0usize;
        let hashes = parallel_map_progress(
            &hash_targets,
            METADATA_HASH_WORKERS,
            |(_, _, path)| hash_file(Path::new(path)).unwrap_or_default(),
            |index| {
                completed_hashes += 1;
                progress(ProgressUpdate::new(
                    overall_done,
                    total.max(1),
                    completed_hashes,
                    hash_total,
                    format!(
                        "并行计算写入前哈希 {completed_hashes}/{hash_total}：{}",
                        hash_targets[index].2
                    ),
                ));
            },
        );
        for (target, hash) in hash_targets.into_iter().zip(hashes) {
            folders[target.0].files[target.1].before_hash = hash;
        }
    }
    progress(ProgressUpdate::new(
        total,
        total,
        total.max(1),
        total.max(1),
        "整理补全计划".into(),
    ));
    let mut summary = MetadataSummary {
        albums: entries.len(),
        ..MetadataSummary::default()
    };
    for entry in &entries {
        if entry.action == MetadataAction::Apply {
            summary.proposed_albums += 1;
        } else {
            summary.skipped += 1;
        }
        if entry.reason_code.as_deref() == Some("ambiguous") {
            summary.ambiguous += 1;
        }
        if matches!(
            entry.reason_code.as_deref(),
            Some("unsupported_format" | "cue_span_unsupported")
        ) {
            summary.unsupported += 1;
        }
        for file in &entry.files {
            summary.files += 1;
            if file.changes.iter().any(|change| change.overwrite) {
                // counted below
            }
            if !file.writable {
                summary.unsupported += 1;
            }
            if file
                .cover
                .as_ref()
                .is_some_and(|cover| cover.action == "embed")
            {
                summary.covers += 1;
            }
        }
    }
    for folder in &folders {
        for file in &folder.files {
            if !file.changes.is_empty() || file.cover.is_some() {
                summary.changed_files += 1;
            }
            summary.field_changes += file.changes.len();
        }
        if folder.sidecar.is_some() {
            summary.covers += 1;
        }
    }
    let token = compute_token(options, &entries, &folders);
    progress(ProgressUpdate::new(
        total,
        total,
        total.max(1),
        total.max(1),
        "补全计划已生成".into(),
    ));
    Ok(BuiltMetadataPlan {
        public: MetadataPlan {
            token,
            options: options.clone(),
            summary,
            entries,
        },
        folders,
    })
}
