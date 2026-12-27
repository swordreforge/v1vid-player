//! Read-only slimming analysis pipeline.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use crate::api::dto::{
    SlimAnalyzeOptions, SlimConfidence, SlimGroup, SlimKind, SlimNote, SlimResult, SlimSummary,
    VocalSource,
};
use crate::db::Db;
use crate::error::{Error, Result};
use crate::model::Track;
use crate::parallel::parallel_map_progress;
use crate::variant::{QualityPreference, SongKey, is_lossless};
use v1vid_tool::vocal::VocalClass;

use super::SlimProgress as Progress;
use super::cache;
use super::evidence::{
    SlimTrack, duration_matches, identical_order, metadata_conflicts, metadata_score,
    parse_quality_preference, same_album, variant_order,
};
use super::fingerprint::{
    AudioFingerprint, CROSS_ALBUM_FINGERPRINT_MIN, VARIANT_FINGERPRINT_MIN, compare_fingerprints,
    fingerprint_audio_with_duration,
};
use super::hash::{file_identity, file_version, pcm_digest, sha256_file, sha256_sample};

const SLIM_WORKERS: usize = 4;
/// Lossless PCM identity requires equal decoded frames, so metadata duration
/// only needs a tight prefilter; 100 ms avoids decoding hundreds of unrelated
/// same-length tracks while tolerating container duration rounding.
const PCM_DURATION_WINDOW_MS: u64 = 100;
const MAX_WARNINGS: usize = 24;

struct AnalysisWarnings {
    items: Vec<String>,
    suppressed: usize,
}

impl AnalysisWarnings {
    fn new() -> Self {
        Self {
            items: Vec::new(),
            suppressed: 0,
        }
    }

    fn push(&mut self, message: String) {
        if self.items.len() < MAX_WARNINGS {
            self.items.push(message);
        } else {
            self.suppressed += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.suppressed > 0 {
            self.items
                .push(format!("另有 {} 条警告未列出", self.suppressed));
        }
        self.items
    }
}

#[derive(Debug, Clone)]
struct GroupDraft {
    kind: SlimKind,
    confidence: SlimConfidence,
    members: Vec<usize>,
    keeper: Option<usize>,
    reasons: Vec<SlimNote>,
    conflicts: Vec<SlimNote>,
    bytes_reclaimable: u64,
}

#[derive(Debug, Clone)]
enum PairState {
    Match(f32),
    Blocked(Vec<SlimNote>),
    Review(SlimNote),
    Skip,
}

struct PcmJob {
    key: String,
    path: String,
}

struct FingerprintOutcome {
    fingerprint: AudioFingerprint,
    cached: bool,
}

fn cancel_error() -> Error {
    Error::Other("曲库瘦身分析已取消".into())
}

fn report(
    progress: &mut dyn FnMut(Progress),
    stage: &'static str,
    total: usize,
    done: usize,
    current: Option<String>,
) {
    progress(Progress {
        stage,
        total,
        done,
        current,
    });
}

fn snapshot_tracks(
    db: &Db,
    summary: &mut SlimSummary,
    warnings: &mut AnalysisWarnings,
) -> Result<Vec<SlimTrack>> {
    let tracks = db.list_tracks()?;
    summary.tracks_scanned = tracks.len();
    let vocal_rows: HashMap<String, (VocalClass, VocalSource)> = db
        .vocal_snapshot()?
        .entries
        .into_iter()
        .map(|entry| (entry.path, (entry.class, entry.source)))
        .collect();

    let mut result = Vec::with_capacity(tracks.len());
    for mut track in tracks {
        if track.is_reference() {
            summary.skipped_reference += 1;
            continue;
        }
        if track.cue_span().is_some() || track.media_path.is_some() {
            summary.skipped_cue += 1;
            continue;
        }
        let path = PathBuf::from(&track.path);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                summary.skipped_missing += 1;
                continue;
            }
            Err(error) => {
                summary.errors += 1;
                warnings.push(format!("无法读取文件状态 {}：{error}", track.path));
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            summary.skipped_symlink += 1;
            continue;
        }
        if !metadata.is_file() {
            summary.skipped_invalid += 1;
            continue;
        }
        if metadata.len() == 0 {
            summary.skipped_invalid += 1;
            continue;
        }
        let actual_size = metadata.len();
        let modified = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(track.mtime);
        track.size = actual_size;
        track.mtime = modified;
        let inode = file_identity(&metadata);
        let score = metadata_score(&track);
        let (vocal_class, vocal_source) = match vocal_rows.get(&track.path) {
            Some((class, source)) => (Some(*class), Some(*source)),
            None => (None, None),
        };
        result.push(SlimTrack {
            track,
            actual_size,
            vocal_class,
            vocal_source,
            metadata_score: score,
            inode,
        });
    }
    Ok(result)
}

fn collect_pair_conflicts(tracks: &[SlimTrack], members: &[usize]) -> Vec<SlimNote> {
    let mut unique = BTreeSet::new();
    for first in 0..members.len() {
        for second in first + 1..members.len() {
            let a = members[first];
            let b = members[second];
            let album_match = same_album(&tracks[a].track, &tracks[b].track);
            for note in metadata_conflicts(&tracks[a], &tracks[b], album_match) {
                unique.insert((note.code, note.detail));
            }
        }
    }
    unique
        .into_iter()
        .map(|(code, detail)| SlimNote::new(code, detail))
        .collect()
}

fn find_hardlinks(tracks: &[SlimTrack], groups: &mut Vec<GroupDraft>) -> HashSet<usize> {
    let mut by_inode: BTreeMap<(u64, u64), Vec<usize>> = BTreeMap::new();
    for (index, track) in tracks.iter().enumerate() {
        if let Some(identity) = track.inode {
            by_inode.entry(identity).or_default().push(index);
        }
    }
    let mut excluded = HashSet::new();
    for members in by_inode.into_values() {
        if members.len() < 2 {
            continue;
        }
        let mut sorted = members.clone();
        sorted.sort_by(|&a, &b| identical_order(&tracks[a], &tracks[b]));
        for &index in sorted.iter().skip(1) {
            excluded.insert(index);
        }
        let mut by_path = sorted;
        by_path.sort_by(|&a, &b| tracks[a].track.path.cmp(&tracks[b].track.path));
        groups.push(GroupDraft {
            kind: SlimKind::Hardlink,
            confidence: SlimConfidence::Strong,
            members: by_path,
            keeper: None,
            reasons: vec![SlimNote::new(
                "hardlink_same_inode",
                "多个路径共享同一 inode，移出单个路径不会释放磁盘空间",
            )],
            conflicts: Vec::new(),
            bytes_reclaimable: 0,
        });
    }
    excluded
}

fn compatible_layout(first: &Track, second: &Track) -> bool {
    if let (Some(a), Some(b)) = (first.sample_rate, second.sample_rate)
        && a != b
    {
        return false;
    }
    if let (Some(a), Some(b)) = (first.channels, second.channels)
        && a != b
    {
        return false;
    }
    true
}

fn hash_candidates(
    tracks: &[SlimTrack],
    active: &[usize],
    progress: &mut dyn FnMut(Progress),
    cancel: &(dyn Fn() -> bool + Sync),
    summary: &mut SlimSummary,
    warnings: &mut AnalysisWarnings,
) -> Result<(HashMap<usize, String>, Vec<GroupDraft>)> {
    let mut by_size: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for &index in active {
        by_size
            .entry(tracks[index].actual_size)
            .or_default()
            .push(index);
    }
    let mut targets = Vec::new();
    for members in by_size.values() {
        if members.len() >= 2 {
            targets.extend(members.iter().copied());
        }
    }
    targets.sort_by(|&a, &b| tracks[a].track.path.cmp(&tracks[b].track.path));

    let mut sample_groups: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    if !targets.is_empty() {
        if cancel() {
            return Err(cancel_error());
        }
        report(progress, "hash", targets.len(), 0, None);
        let mut completed = 0usize;
        let results = parallel_map_progress(
            &targets,
            SLIM_WORKERS,
            |&index| -> Result<Option<String>> {
                let track = &tracks[index];
                if cancel() {
                    return Ok(None);
                }
                let path = PathBuf::from(&track.track.path);
                let before = file_version(&path)?;
                let Some(sample) = sha256_sample(&path, cancel)? else {
                    return Ok(None);
                };
                let after = file_version(&path)?;
                if after != before {
                    return Err(Error::Other(format!(
                        "文件在分析期间发生变化：{}",
                        track.track.path
                    )));
                }
                Ok(Some(sample))
            },
            |index| {
                completed += 1;
                report(
                    progress,
                    "hash",
                    targets.len(),
                    completed,
                    Some(tracks[targets[index]].track.path.clone()),
                );
            },
        );
        for (&index, result) in targets.iter().zip(results) {
            match result {
                Ok(Some(sample)) => sample_groups.entry(sample).or_default().push(index),
                Ok(None) => return Err(cancel_error()),
                Err(error) => {
                    summary.errors += 1;
                    warnings.push(format!(
                        "采样哈希失败 {}：{error}",
                        tracks[index].track.path
                    ));
                }
            }
        }
    }

    let mut full_targets: Vec<usize> = sample_groups
        .into_values()
        .filter(|members| members.len() >= 2)
        .flatten()
        .collect();
    full_targets.sort_by(|&a, &b| tracks[a].track.path.cmp(&tracks[b].track.path));

    let mut content_hash = HashMap::new();
    if !full_targets.is_empty() {
        if cancel() {
            return Err(cancel_error());
        }
        report(progress, "hash", full_targets.len(), 0, None);
        let mut completed = 0usize;
        let results = parallel_map_progress(
            &full_targets,
            SLIM_WORKERS,
            |&index| -> Result<Option<String>> {
                let track = &tracks[index];
                if cancel() {
                    return Ok(None);
                }
                let path = PathBuf::from(&track.track.path);
                let before = file_version(&path)?;
                let Some(hash) = sha256_file(&path, cancel)? else {
                    return Ok(None);
                };
                let after = file_version(&path)?;
                if after != before {
                    return Err(Error::Other(format!(
                        "文件在分析期间发生变化：{}",
                        track.track.path
                    )));
                }
                Ok(Some(hash))
            },
            |index| {
                completed += 1;
                report(
                    progress,
                    "hash",
                    full_targets.len(),
                    completed,
                    Some(tracks[full_targets[index]].track.path.clone()),
                );
            },
        );
        for (&index, result) in full_targets.iter().zip(results) {
            match result {
                Ok(Some(hash)) => {
                    summary.files_hashed += 1;
                    content_hash.insert(index, hash);
                }
                Ok(None) => return Err(cancel_error()),
                Err(error) => {
                    summary.errors += 1;
                    warnings.push(format!(
                        "内容哈希失败 {}：{error}",
                        tracks[index].track.path
                    ));
                }
            }
        }
    }

    let mut by_digest: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (&index, hash) in &content_hash {
        by_digest.entry(hash.clone()).or_default().push(index);
    }
    let mut groups = Vec::new();
    for members in by_digest.into_values() {
        if members.len() < 2 {
            continue;
        }
        let mut sorted = members;
        sorted.sort_by(|&a, &b| identical_order(&tracks[a], &tracks[b]));
        let conflicts = collect_pair_conflicts(tracks, &sorted);
        let (keeper, bytes) = if conflicts.is_empty() {
            let keeper = sorted[0];
            let bytes = sorted
                .iter()
                .skip(1)
                .map(|&index| tracks[index].actual_size)
                .sum();
            (Some(keeper), bytes)
        } else {
            (None, 0)
        };
        groups.push(GroupDraft {
            kind: SlimKind::ExactFile,
            confidence: SlimConfidence::Strong,
            members: sorted,
            keeper,
            reasons: vec![SlimNote::new("exact_sha256", "文件内容 SHA-256 完全一致")],
            conflicts,
            bytes_reclaimable: bytes,
        });
    }
    Ok((content_hash, groups))
}

fn pcm_groups(
    tracks: &[SlimTrack],
    active: &[usize],
    content_hash: &HashMap<usize, String>,
    progress: &mut dyn FnMut(Progress),
    cancel: &(dyn Fn() -> bool + Sync),
    summary: &mut SlimSummary,
    warnings: &mut AnalysisWarnings,
) -> Result<(Vec<GroupDraft>, HashSet<usize>)> {
    let mut lossless: Vec<usize> = active
        .iter()
        .copied()
        .filter(|&index| is_lossless(&tracks[index].track) && tracks[index].track.duration_ms > 0)
        .collect();
    lossless.sort_by_key(|&index| tracks[index].track.duration_ms);

    let mut candidates = BTreeSet::new();
    for (first, &a) in lossless.iter().enumerate() {
        for &b in &lossless[first + 1..] {
            if tracks[b]
                .track
                .duration_ms
                .saturating_sub(tracks[a].track.duration_ms)
                > PCM_DURATION_WINDOW_MS
            {
                break;
            }
            if !compatible_layout(&tracks[a].track, &tracks[b].track) {
                continue;
            }
            candidates.insert(a);
            candidates.insert(b);
        }
    }

    let mut job_map: BTreeMap<String, PcmJob> = BTreeMap::new();
    for &index in &candidates {
        let key = if let Some(hash) = content_hash.get(&index) {
            format!("sha256:{hash}")
        } else {
            format!("path:{}", tracks[index].track.path)
        };
        job_map.entry(key.clone()).or_insert_with(|| PcmJob {
            key,
            path: tracks[index].track.path.clone(),
        });
    }
    let jobs: Vec<PcmJob> = job_map.into_values().collect();
    let mut digests: HashMap<String, super::hash::PcmDigest> = HashMap::new();
    if !jobs.is_empty() {
        if cancel() {
            return Err(cancel_error());
        }
        report(progress, "pcm", jobs.len(), 0, None);
        let mut completed = 0usize;
        let results = parallel_map_progress(
            &jobs,
            SLIM_WORKERS,
            |job| -> Result<Option<super::hash::PcmDigest>> {
                if cancel() {
                    return Ok(None);
                }
                let path = PathBuf::from(&job.path);
                let before = file_version(&path)?;
                let Some(digest) = pcm_digest(&path, cancel)? else {
                    return Ok(None);
                };
                let after = file_version(&path)?;
                if after != before {
                    return Err(Error::Other(format!(
                        "文件在分析期间发生变化：{}",
                        job.path
                    )));
                }
                Ok(Some(digest))
            },
            |index| {
                completed += 1;
                report(
                    progress,
                    "pcm",
                    jobs.len(),
                    completed,
                    Some(jobs[index].path.clone()),
                );
            },
        );
        for (job, result) in jobs.iter().zip(results) {
            match result {
                Ok(Some(digest)) => {
                    summary.pcm_hashed += 1;
                    digests.insert(job.key.clone(), digest);
                }
                Ok(None) => return Err(cancel_error()),
                Err(error) => {
                    summary.errors += 1;
                    warnings.push(format!("PCM 哈希失败 {}：{error}", job.path));
                }
            }
        }
    }

    let mut by_key: BTreeMap<(String, u32, u64, bool), Vec<usize>> = BTreeMap::new();
    for &index in &candidates {
        let key = if let Some(hash) = content_hash.get(&index) {
            format!("sha256:{hash}")
        } else {
            format!("path:{}", tracks[index].track.path)
        };
        if let Some(digest) = digests.get(&key) {
            by_key.entry(digest.key()).or_default().push(index);
        }
    }

    let mut groups = Vec::new();
    let mut covered = HashSet::new();
    for members in by_key.into_values() {
        if members.len() < 2 {
            continue;
        }
        let unique_hashes: BTreeSet<&String> = members
            .iter()
            .filter_map(|index| content_hash.get(index))
            .collect();
        let all_have_hash = members.iter().all(|index| content_hash.contains_key(index));
        if all_have_hash && unique_hashes.len() <= 1 {
            // All members are byte-identical; the exact-file group covers them.
            continue;
        }
        let mut sorted = members;
        sorted.sort_by(|&a, &b| identical_order(&tracks[a], &tracks[b]));
        let conflicts = collect_pair_conflicts(tracks, &sorted);
        let (keeper, bytes) = if conflicts.is_empty() {
            let keeper = sorted[0];
            let bytes = sorted
                .iter()
                .skip(1)
                .map(|&index| tracks[index].actual_size)
                .sum();
            (Some(keeper), bytes)
        } else {
            (None, 0)
        };
        covered.extend(sorted.iter().copied());
        groups.push(GroupDraft {
            kind: SlimKind::AudioIdentical,
            confidence: SlimConfidence::Strong,
            members: sorted,
            keeper,
            reasons: vec![SlimNote::new(
                "pcm_identical",
                "无损解码后的 PCM 采样、采样率、声道与帧数一致",
            )],
            conflicts,
            bytes_reclaimable: bytes,
        });
    }
    Ok((groups, covered))
}

fn build_representatives(active: &[usize], audio_groups: &[&GroupDraft]) -> Vec<usize> {
    let mut cluster_rep: HashMap<usize, usize> = HashMap::new();
    let mut excluded = HashSet::new();
    for group in audio_groups {
        if !group.conflicts.is_empty() {
            for &index in &group.members {
                excluded.insert(index);
            }
            continue;
        }
        let Some(rep) = group.keeper else {
            for &index in &group.members {
                excluded.insert(index);
            }
            continue;
        };
        for &index in &group.members {
            cluster_rep.insert(index, rep);
        }
    }
    let mut reps = Vec::new();
    for &index in active {
        if excluded.contains(&index) {
            continue;
        }
        match cluster_rep.get(&index) {
            Some(&rep) if rep != index => {}
            Some(_) => reps.push(index),
            None => reps.push(index),
        }
    }
    reps.sort_unstable();
    reps.dedup();
    reps
}

fn pair_state(matrix: &[Vec<PairState>], first: usize, second: usize) -> &PairState {
    if first < second {
        &matrix[first][second]
    } else {
        &matrix[second][first]
    }
}

fn pair_is_match(matrix: &[Vec<PairState>], first: usize, second: usize) -> bool {
    matches!(pair_state(matrix, first, second), PairState::Match(_))
}

fn eval_pair(
    first: usize,
    second: usize,
    tracks: &[SlimTrack],
    options: &SlimAnalyzeOptions,
    threshold: f32,
    compare_track_disc: bool,
    fingerprints: &HashMap<usize, std::result::Result<AudioFingerprint, String>>,
) -> PairState {
    let a = &tracks[first].track;
    let b = &tracks[second].track;
    if a.duration_ms == 0 || b.duration_ms == 0 {
        return PairState::Review(SlimNote::new("missing_duration", "缺少时长，未自动确认"));
    }
    if !duration_matches(a, b) {
        return PairState::Skip;
    }
    let conflicts = metadata_conflicts(
        &tracks[first],
        &tracks[second],
        compare_track_disc && same_album(a, b),
    );
    if !conflicts.is_empty() {
        return PairState::Blocked(conflicts);
    }
    if !options.fingerprint {
        return PairState::Review(SlimNote::new("fingerprint_disabled", "未启用音频指纹确认"));
    }
    match (fingerprints.get(&first), fingerprints.get(&second)) {
        (Some(Ok(first_fp)), Some(Ok(second_fp))) => {
            let matched = compare_fingerprints(first_fp, second_fp);
            if matched.matched(threshold) {
                PairState::Match(matched.similarity)
            } else if matched.similarity < 0.4 || matched.matched_fraction < 0.25 {
                PairState::Review(SlimNote::new(
                    "fingerprint_mismatch",
                    format!(
                        "音频指纹相似度 {:.3}，有效覆盖率 {:.1}%，最长差异 {:.1}s（阈值 {:.2}；偏移 {} 帧，重叠 {} 帧）",
                        matched.similarity,
                        matched.matched_fraction * 100.0,
                        matched.longest_mismatch_seconds(),
                        threshold,
                        matched.shift_frames,
                        matched.overlap_frames
                    ),
                ))
            } else {
                PairState::Review(SlimNote::new(
                    "fingerprint_partial_match",
                    format!(
                        "仅部分片段匹配或存在局部差异：音频指纹相似度 {:.3}，有效覆盖率 {:.1}%（匹配 {}/{} 内容帧），最长连续差异 {:.1}s，阈值 {:.2}；偏移 {} 帧，活跃重叠 {} 帧",
                        matched.similarity,
                        matched.matched_fraction * 100.0,
                        matched.matched_frames,
                        matched.content_frames,
                        matched.longest_mismatch_seconds(),
                        threshold,
                        matched.shift_frames,
                        matched.active_frames
                    ),
                ))
            }
        }
        (Some(Err(error)), _) | (_, Some(Err(error))) => {
            PairState::Review(SlimNote::new("fingerprint_unavailable", error.clone()))
        }
        _ => PairState::Review(SlimNote::new("fingerprint_unavailable", "未获得音频指纹")),
    }
}

fn push_cross_review_components(
    groups: &mut Vec<GroupDraft>,
    matrix: &[Vec<PairState>],
    sorted: &[usize],
    leftovers: &[usize],
) {
    let mut visited = HashSet::new();
    for &start in leftovers {
        if visited.contains(&start) {
            continue;
        }
        let mut stack = vec![start];
        visited.insert(start);
        let mut component = Vec::new();
        while let Some(current) = stack.pop() {
            component.push(current);
            for &other in leftovers {
                if other == current || visited.contains(&other) {
                    continue;
                }
                if matches!(
                    pair_state(matrix, current, other),
                    PairState::Blocked(_) | PairState::Review(_)
                ) {
                    visited.insert(other);
                    stack.push(other);
                }
            }
        }
        if component.len() < 2 {
            continue;
        }
        component.sort_unstable();
        let members: Vec<usize> = component.iter().map(|&position| sorted[position]).collect();
        let mut conflict_set = BTreeSet::new();
        let mut review_set = BTreeSet::new();
        for first in 0..component.len() {
            for second in first + 1..component.len() {
                match pair_state(matrix, component[first], component[second]) {
                    PairState::Blocked(notes) => {
                        for note in notes {
                            conflict_set.insert((note.code.clone(), note.detail.clone()));
                        }
                    }
                    PairState::Review(note) => {
                        review_set.insert((note.code.clone(), note.detail.clone()));
                    }
                    PairState::Match(_) | PairState::Skip => {}
                }
            }
        }
        let mut reasons = vec![SlimNote::new(
            "same_song_metadata",
            "同曲元数据键一致，但证据不足或存在冲突",
        )];
        for (code, detail) in review_set {
            reasons.push(SlimNote::new(code, detail));
        }
        let conflicts = conflict_set
            .into_iter()
            .map(|(code, detail)| SlimNote::new(code, detail))
            .collect();
        groups.push(GroupDraft {
            kind: SlimKind::Review,
            confidence: SlimConfidence::Low,
            members,
            keeper: None,
            reasons,
            conflicts,
            bytes_reclaimable: 0,
        });
    }
}

struct MetadataBuckets {
    e3: BTreeMap<(String, String, String), Vec<usize>>,
    e4: BTreeMap<(String, String), Vec<usize>>,
}

fn build_metadata_buckets(tracks: &[SlimTrack], reps: &[usize]) -> MetadataBuckets {
    let mut e3 = BTreeMap::new();
    let mut e4 = BTreeMap::new();
    for &index in reps {
        let track = &tracks[index].track;
        let title_artist = SongKey::from_fields(&track.title, &track.artist, "");
        if title_artist.title.is_empty() || title_artist.artist.is_empty() {
            continue;
        }
        let key = SongKey::from_track(track);
        e3.entry((key.title, key.artist, key.album))
            .or_insert_with(Vec::new)
            .push(index);
        e4.entry((title_artist.title, title_artist.artist))
            .or_insert_with(Vec::new)
            .push(index);
    }
    MetadataBuckets { e3, e4 }
}

fn analyze_metadata_groups(
    tracks: &[SlimTrack],
    buckets: &MetadataBuckets,
    options: &SlimAnalyzeOptions,
    preference: QualityPreference,
    fingerprints: &HashMap<usize, std::result::Result<AudioFingerprint, String>>,
    groups: &mut Vec<GroupDraft>,
) -> Result<()> {
    for members in buckets.e3.values() {
        if members.len() < 2 {
            continue;
        }
        let mut sorted = members.clone();
        sorted.sort_by(|&a, &b| variant_order(&tracks[a], &tracks[b], preference));
        let count = sorted.len();
        let mut matrix = vec![vec![PairState::Skip; count]; count];
        for first in 0..count {
            for second in first + 1..count {
                matrix[first][second] = eval_pair(
                    sorted[first],
                    sorted[second],
                    tracks,
                    options,
                    VARIANT_FINGERPRINT_MIN,
                    true,
                    fingerprints,
                );
            }
        }
        let mut assigned = vec![false; count];
        for seed in 0..count {
            if assigned[seed] {
                continue;
            }
            let mut cluster = vec![seed];
            let candidates: Vec<usize> = (seed + 1..count)
                .filter(|&candidate| !assigned[candidate])
                .collect();
            for candidate in candidates {
                let consistent = cluster
                    .iter()
                    .all(|&member| pair_is_match(&matrix, member, candidate));
                if consistent {
                    cluster.push(candidate);
                }
            }
            if cluster.len() < 2 {
                continue;
            }
            for &position in &cluster {
                assigned[position] = true;
            }
            let mut minimum_similarity = 1.0f32;
            for first in 0..cluster.len() {
                for second in first + 1..cluster.len() {
                    if let PairState::Match(similarity) =
                        pair_state(&matrix, cluster[first], cluster[second])
                    {
                        minimum_similarity = minimum_similarity.min(*similarity);
                    }
                }
            }
            let member_indices: Vec<usize> =
                cluster.iter().map(|&position| sorted[position]).collect();
            let keeper = member_indices[0];
            let bytes = member_indices
                .iter()
                .skip(1)
                .map(|&index| tracks[index].actual_size)
                .sum();
            groups.push(GroupDraft {
                kind: SlimKind::SameSongVariant,
                confidence: SlimConfidence::Medium,
                members: member_indices,
                keeper: Some(keeper),
                reasons: vec![
                    SlimNote::new("same_song_metadata", "标题、艺术家、专辑规范化后一致"),
                    SlimNote::new("duration_match", "时长在容差内"),
                    SlimNote::new(
                        "fingerprint_match",
                        format!("音频指纹相似度 {minimum_similarity:.3}"),
                    ),
                    SlimNote::new(
                        "quality_preference",
                        format!("音质偏好：{}", preference.as_str()),
                    ),
                ],
                conflicts: Vec::new(),
                bytes_reclaimable: bytes,
            });
        }
        let leftovers: Vec<usize> = (0..count).filter(|&position| !assigned[position]).collect();
        if leftovers.len() >= 2 {
            push_cross_review_components(groups, &matrix, &sorted, &leftovers);
        }
    }

    for members in buckets.e4.values() {
        if members.len() < 2 {
            continue;
        }
        let mut sorted = members.clone();
        sorted.sort_by(|&a, &b| {
            tracks[b]
                .metadata_score
                .cmp(&tracks[a].metadata_score)
                .then_with(|| tracks[a].track.path.cmp(&tracks[b].track.path))
        });
        let count = sorted.len();
        let mut matrix = vec![vec![PairState::Skip; count]; count];
        for first in 0..count {
            for second in first + 1..count {
                let a = &tracks[sorted[first]].track;
                let b = &tracks[sorted[second]].track;
                if same_album(a, b) {
                    continue;
                }
                matrix[first][second] = eval_pair(
                    sorted[first],
                    sorted[second],
                    tracks,
                    options,
                    CROSS_ALBUM_FINGERPRINT_MIN,
                    false,
                    fingerprints,
                );
            }
        }
        let mut assigned = vec![false; count];
        for seed in 0..count {
            if assigned[seed] {
                continue;
            }
            let mut cluster = vec![seed];
            let candidates: Vec<usize> = (seed + 1..count)
                .filter(|&candidate| !assigned[candidate])
                .collect();
            for candidate in candidates {
                if cluster
                    .iter()
                    .all(|&member| pair_is_match(&matrix, member, candidate))
                {
                    cluster.push(candidate);
                }
            }
            if cluster.len() < 2 {
                continue;
            }
            for &position in &cluster {
                assigned[position] = true;
            }
            let mut minimum_similarity = 1.0f32;
            for first in 0..cluster.len() {
                for second in first + 1..cluster.len() {
                    if let PairState::Match(similarity) =
                        pair_state(&matrix, cluster[first], cluster[second])
                    {
                        minimum_similarity = minimum_similarity.min(*similarity);
                    }
                }
            }
            let member_indices: Vec<usize> =
                cluster.iter().map(|&position| sorted[position]).collect();
            groups.push(GroupDraft {
                kind: SlimKind::CrossAlbum,
                confidence: SlimConfidence::Medium,
                members: member_indices,
                keeper: None,
                reasons: vec![
                    SlimNote::new(
                        "cross_album_same_recording",
                        "跨专辑的标题、艺术家、时长与音频指纹一致",
                    ),
                    SlimNote::new(
                        "fingerprint_match",
                        format!("音频指纹相似度 {minimum_similarity:.3}"),
                    ),
                    SlimNote::new("report_only", "跨专辑重复只报告，不推荐移出"),
                ],
                conflicts: Vec::new(),
                bytes_reclaimable: 0,
            });
        }
    }
    Ok(())
}

fn fingerprint_candidates(
    tracks: &[SlimTrack],
    buckets: &MetadataBuckets,
    options: &SlimAnalyzeOptions,
) -> BTreeSet<usize> {
    let mut needed = BTreeSet::new();
    if !options.fingerprint {
        return needed;
    }
    for members in buckets.e3.values() {
        for first in 0..members.len() {
            for second in first + 1..members.len() {
                let a = members[first];
                let b = members[second];
                if !duration_matches(&tracks[a].track, &tracks[b].track) {
                    continue;
                }
                if !metadata_conflicts(&tracks[a], &tracks[b], true).is_empty() {
                    continue;
                }
                needed.insert(a);
                needed.insert(b);
            }
        }
    }
    for members in buckets.e4.values() {
        for first in 0..members.len() {
            for second in first + 1..members.len() {
                let a = members[first];
                let b = members[second];
                if same_album(&tracks[a].track, &tracks[b].track) {
                    continue;
                }
                if !duration_matches(&tracks[a].track, &tracks[b].track) {
                    continue;
                }
                if !metadata_conflicts(&tracks[a], &tracks[b], false).is_empty() {
                    continue;
                }
                needed.insert(a);
                needed.insert(b);
            }
        }
    }
    needed
}

fn compute_fingerprints(
    tracks: &[SlimTrack],
    needed: BTreeSet<usize>,
    cache_dir: Option<&Path>,
    progress: &mut dyn FnMut(Progress),
    cancel: &(dyn Fn() -> bool + Sync),
    summary: &mut SlimSummary,
    warnings: &mut AnalysisWarnings,
) -> Result<HashMap<usize, std::result::Result<AudioFingerprint, String>>> {
    let items: Vec<usize> = needed.into_iter().collect();
    let mut fingerprints = HashMap::new();
    if items.is_empty() {
        return Ok(fingerprints);
    }
    if cancel() {
        return Err(cancel_error());
    }
    report(progress, "fingerprint", items.len(), 0, None);
    let mut completed = 0usize;
    let results = parallel_map_progress(
        &items,
        SLIM_WORKERS,
        |&index| -> Result<Option<FingerprintOutcome>> {
            let track = &tracks[index];
            if cancel() {
                return Ok(None);
            }
            let path = PathBuf::from(&track.track.path);
            let before = file_version(&path)?;
            if let Some(directory) = cache_dir
                && let Some(cached) = cache::load(directory, &track.track.path, &before)
            {
                let after = file_version(&path)?;
                if after != before {
                    return Err(Error::Other(format!(
                        "文件在分析期间发生变化：{}",
                        track.track.path
                    )));
                }
                return Ok(Some(FingerprintOutcome {
                    fingerprint: cached,
                    cached: true,
                }));
            }
            let Some(fingerprint) =
                fingerprint_audio_with_duration(&path, track.track.duration_ms, cancel)?
            else {
                return Ok(None);
            };
            let after = file_version(&path)?;
            if after != before {
                return Err(Error::Other(format!(
                    "文件在分析期间发生变化：{}",
                    track.track.path
                )));
            }
            if let Some(directory) = cache_dir {
                cache::store(directory, &track.track.path, &before, &fingerprint);
            }
            Ok(Some(FingerprintOutcome {
                fingerprint,
                cached: false,
            }))
        },
        |index| {
            completed += 1;
            report(
                progress,
                "fingerprint",
                items.len(),
                completed,
                Some(tracks[items[index]].track.path.clone()),
            );
        },
    );
    for (&index, result) in items.iter().zip(results) {
        match result {
            Ok(Some(outcome)) => {
                if outcome.cached {
                    summary.fingerprints_cached += 1;
                } else {
                    summary.fingerprints_computed += 1;
                }
                fingerprints.insert(index, Ok(outcome.fingerprint));
            }
            Ok(None) => return Err(cancel_error()),
            Err(error) => {
                summary.errors += 1;
                warnings.push(format!(
                    "音频指纹失败 {}：{error}",
                    tracks[index].track.path
                ));
                fingerprints.insert(index, Err(error.to_string()));
            }
        }
    }
    if let Some(directory) = cache_dir {
        cache::prune(directory);
    }
    Ok(fingerprints)
}

fn group_path_key(group: &GroupDraft, tracks: &[SlimTrack]) -> String {
    if let Some(keeper) = group.keeper {
        return tracks[keeper].track.path.clone();
    }
    group
        .members
        .iter()
        .map(|&index| tracks[index].track.path.as_str())
        .min()
        .unwrap_or_default()
        .to_string()
}

fn finalize_groups(
    mut drafts: Vec<GroupDraft>,
    tracks: &[SlimTrack],
    spectral_hints: &HashMap<usize, f32>,
    summary: &mut SlimSummary,
) -> Vec<SlimGroup> {
    drafts.sort_by(|first, second| {
        first
            .kind
            .cmp(&second.kind)
            .then_with(|| group_path_key(first, tracks).cmp(&group_path_key(second, tracks)))
            .then_with(|| first.members.len().cmp(&second.members.len()))
    });
    let mut counters: BTreeMap<SlimKind, usize> = BTreeMap::new();
    let mut groups = Vec::with_capacity(drafts.len());
    for draft in drafts {
        let count = counters.entry(draft.kind).or_insert(0);
        *count += 1;
        let id = format!("{}-{:03}", draft.kind.as_str(), *count);
        let mut members = draft.members;
        members.sort_by(|&a, &b| {
            let a_keeper = draft.keeper == Some(a);
            let b_keeper = draft.keeper == Some(b);
            b_keeper
                .cmp(&a_keeper)
                .then_with(|| tracks[a].track.path.cmp(&tracks[b].track.path))
        });
        members.dedup();
        let entries = members
            .iter()
            .map(|&index| {
                tracks[index].entry(
                    draft.keeper == Some(index),
                    spectral_hints.get(&index).copied(),
                )
            })
            .collect();
        summary.groups += 1;
        summary.bytes_reclaimable += draft.bytes_reclaimable;
        match draft.kind {
            SlimKind::ExactFile => summary.exact_files += 1,
            SlimKind::AudioIdentical => summary.audio_identical += 1,
            SlimKind::SameSongVariant => summary.same_song_variants += 1,
            SlimKind::CrossAlbum => summary.cross_album += 1,
            SlimKind::Hardlink => summary.hardlinks += 1,
            SlimKind::Review => summary.review += 1,
        }
        groups.push(SlimGroup {
            id,
            kind: draft.kind,
            confidence: draft.confidence,
            keeper: draft.keeper.map(|index| tracks[index].track.path.clone()),
            entries,
            reasons: draft.reasons,
            conflicts: draft.conflicts,
            bytes_reclaimable: draft.bytes_reclaimable,
        });
    }
    groups
}

/// Runs one read-only slimming analysis pass. Never modifies library files or
/// DB rows; only optional advisory fingerprint cache files are written under
/// `cache_dir` when supplied.
pub(crate) fn analyze_with_progress(
    db: &Db,
    options: &SlimAnalyzeOptions,
    cache_dir: Option<&Path>,
    progress: &mut dyn FnMut(Progress),
    cancel: &(dyn Fn() -> bool + Sync),
) -> Result<SlimResult> {
    let preference = parse_quality_preference(&options.quality_preference).ok_or_else(|| {
        Error::Other(format!(
            "invalid quality_preference: {}",
            options.quality_preference
        ))
    })?;
    if cancel() {
        return Err(cancel_error());
    }
    let revision = db.library_revision();
    report(progress, "snapshot", 0, 0, None);
    let mut summary = SlimSummary::default();
    let mut warnings = AnalysisWarnings::new();
    let tracks = snapshot_tracks(db, &mut summary, &mut warnings)?;
    if cancel() {
        return Err(cancel_error());
    }

    let mut drafts = Vec::new();
    let excluded = find_hardlinks(&tracks, &mut drafts);
    let active: Vec<usize> = (0..tracks.len())
        .filter(|index| !excluded.contains(index))
        .collect();

    let (content_hash, exact_drafts) = hash_candidates(
        &tracks,
        &active,
        progress,
        cancel,
        &mut summary,
        &mut warnings,
    )?;
    let (pcm_drafts, covered_by_audio) = pcm_groups(
        &tracks,
        &active,
        &content_hash,
        progress,
        cancel,
        &mut summary,
        &mut warnings,
    )?;
    let exact_drafts: Vec<GroupDraft> = exact_drafts
        .into_iter()
        .filter(|group| {
            !group
                .members
                .iter()
                .all(|index| covered_by_audio.contains(index))
        })
        .collect();
    let audio_groups: Vec<&GroupDraft> = exact_drafts.iter().chain(pcm_drafts.iter()).collect();
    let reps = build_representatives(&active, &audio_groups);
    drafts.extend(exact_drafts);
    drafts.extend(pcm_drafts);
    if cancel() {
        return Err(cancel_error());
    }

    report(progress, "compare", 0, 0, None);
    let buckets = build_metadata_buckets(&tracks, &reps);
    let needed = fingerprint_candidates(&tracks, &buckets, options);
    let fingerprints = compute_fingerprints(
        &tracks,
        needed,
        cache_dir,
        progress,
        cancel,
        &mut summary,
        &mut warnings,
    )?;
    if cancel() {
        return Err(cancel_error());
    }
    report(progress, "compare", 0, 0, None);
    analyze_metadata_groups(
        &tracks,
        &buckets,
        options,
        preference,
        &fingerprints,
        &mut drafts,
    )?;

    let spectral_hints: HashMap<usize, f32> = fingerprints
        .iter()
        .filter_map(|(&index, result)| {
            result
                .as_ref()
                .ok()
                .and_then(|fingerprint| fingerprint.spectral_ceiling_khz)
                .map(|ceiling| (index, ceiling))
        })
        .collect();
    let groups = finalize_groups(drafts, &tracks, &spectral_hints, &mut summary);
    report(progress, "compare", groups.len(), groups.len(), None);
    let normalized_options = SlimAnalyzeOptions {
        fingerprint: options.fingerprint,
        quality_preference: preference.as_str().to_string(),
    };
    Ok(SlimResult {
        read_only: true,
        revision,
        options: normalized_options,
        summary,
        groups,
        warnings: warnings.finish(),
    })
}
