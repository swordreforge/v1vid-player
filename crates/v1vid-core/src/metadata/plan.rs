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

#[derive(Debug, Clone)]
struct Group {
    key: String,
    dir: PathBuf,
    media: Vec<String>,
    tracks: Vec<Track>,
    cue: bool,
}

fn collect_groups(db: &Db, only: Option<&str>) -> Result<Vec<Group>> {
    let tracks = db.list_tracks()?;
    let mut map: BTreeMap<String, Group> = BTreeMap::new();
    for track in tracks {
        let media = track.media().to_string();
        if media.trim().is_empty() {
            continue;
        }
        let media_path = Path::new(&media);
        let dir = album_dir_for_media(media_path);
        let key = dir.to_string_lossy().into_owned();
        if let Some(only) = only
            && !only.trim().is_empty()
            && !key.contains(only)
            && !media.contains(only)
        {
            continue;
        }
        let group = map.entry(key.clone()).or_insert_with(|| Group {
            key,
            dir: dir.clone(),
            media: Vec::new(),
            tracks: Vec::new(),
            cue: false,
        });
        let is_cue =
            track.cue_span().is_some() || track.media_path.is_some() || track.path.contains("#cue");
        group.cue |= is_cue;
        if !group.media.contains(&media) {
            group.media.push(media);
        }
        group.tracks.push(track);
    }
    Ok(map.into_values().collect())
}

fn root_for(path: &Path, roots: &[PathBuf]) -> Option<PathBuf> {
    roots
        .iter()
        .filter(|root| path.starts_with(root))
        .max_by_key(|root| root.components().count())
        .cloned()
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

#[derive(Default)]
struct GroupProbe {
    probed: Vec<ProbedFile>,
    skipped: Vec<String>,
}

enum ProbeOutcome {
    Probed(Box<ProbedFile>),
    Skipped(String),
}

/// Probes every group's media in parallel, then redistributes results in group
/// and media order so callers keep deterministic planning. The callback runs
/// on the coordinator thread as `(done_groups, total_groups, done_files,
/// total_files)`.
fn probe_all_groups(
    groups: &[Group],
    progress: &mut dyn FnMut(usize, usize, usize, usize),
) -> Vec<GroupProbe> {
    let mut results: Vec<GroupProbe> = groups.iter().map(|_| GroupProbe::default()).collect();
    let mut tasks: Vec<(usize, String)> = Vec::new();
    for (group_index, group) in groups.iter().enumerate() {
        for media in &group.media {
            tasks.push((group_index, media.clone()));
        }
    }
    let total_files = tasks.len();
    if total_files == 0 {
        progress(0, groups.len(), 0, 0);
        return results;
    }
    let mut remaining: Vec<usize> = groups.iter().map(|group| group.media.len()).collect();
    let mut done_groups = 0usize;
    let mut done_files = 0usize;
    progress(0, groups.len(), 0, total_files);
    let outcomes = parallel_map_progress(
        &tasks,
        METADATA_PROBE_WORKERS,
        |(_, media)| match probe_file(Path::new(media)) {
            Ok(file) => ProbeOutcome::Probed(Box::new(file)),
            Err(error) => ProbeOutcome::Skipped(format!("{media}: {error}")),
        },
        |index| {
            done_files += 1;
            let group_index = tasks[index].0;
            remaining[group_index] = remaining[group_index].saturating_sub(1);
            if remaining[group_index] == 0 {
                done_groups += 1;
            }
            progress(done_groups, groups.len(), done_files, total_files);
        },
    );
    for ((group_index, media), outcome) in tasks.into_iter().zip(outcomes) {
        let group_result = &mut results[group_index];
        match outcome {
            ProbeOutcome::Probed(file) if file.readable => group_result.probed.push(*file),
            ProbeOutcome::Probed(_) => group_result.skipped.push(format!("{media}: unreadable")),
            ProbeOutcome::Skipped(message) => group_result.skipped.push(message),
        }
    }
    results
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

fn group_label(group: &Group) -> String {
    group
        .dir
        .file_name()
        .and_then(|value| value.to_str())
        .map(str::to_string)
        .unwrap_or_else(|| group.key.clone())
}

fn local_cover_candidate(dir: &Path) -> Option<(PathBuf, &'static str)> {
    use std::io::Read;

    for name in [
        "cover.jpg",
        "cover.jpeg",
        "cover.png",
        "folder.jpg",
        "folder.png",
        "front.jpg",
    ] {
        let path = dir.join(name);
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        if !metadata.is_file() || metadata.len() == 0 {
            continue;
        }
        let mut header = [0u8; 8];
        let Ok(read) = file.read(&mut header) else {
            continue;
        };
        let Some(mime) = image_mime(&header[..read]) else {
            continue;
        };
        return Some((path, mime));
    }
    None
}

fn read_local_cover(path: &Path, mime: &str) -> Option<(Vec<u8>, String, String)> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some((bytes, mime.to_string(), path.to_string_lossy().into_owned()))
}

pub(crate) fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(&[0xFF, 0xD8]) {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else {
        None
    }
}

fn local_changes(
    file: &ProbedFile,
    parsed: &(Option<u32>, Option<u32>, String),
    context_album: &str,
    context_artist: &str,
    year_hint: Option<String>,
    options: &MetadataPlanOptions,
) -> Vec<MetadataFieldChange> {
    let mut changes = Vec::new();
    let overwrite = |field: MetadataField| options.overwrite.contains(&field);
    let mut propose = |field: MetadataField, new: String, force_fill: bool| {
        let value = new.trim();
        if value.is_empty() {
            return;
        }
        let old = file
            .tags
            .field(field)
            .map(str::to_string)
            .filter(|v| !v.trim().is_empty());
        if old.is_some() && !overwrite(field) {
            return;
        }
        if old.as_deref() == Some(value) {
            return;
        }
        if old.is_none() || force_fill || overwrite(field) {
            changes.push(MetadataFieldChange {
                field,
                old: old.clone(),
                old_total: file.tags.field_total(field).map(str::to_string),
                new: value.to_string(),
                overwrite: old.is_some(),
            });
        }
    };
    let stem = Path::new(&file.path)
        .file_stem()
        .and_then(|value| value.to_str())
        .unwrap_or("");
    if file.missing(MetadataField::Title) || overwrite(MetadataField::Title) {
        let (_, _, parsed_title) = parse_and_clean(stem);
        let title = if parsed_title.is_empty() {
            clean_title(stem)
        } else {
            parsed_title
        };
        propose(MetadataField::Title, title, true);
    }
    if file.missing(MetadataField::Artist) || overwrite(MetadataField::Artist) {
        propose(MetadataField::Artist, context_artist.to_string(), true);
    }
    if (file.missing(MetadataField::TrackNo) || overwrite(MetadataField::TrackNo))
        && let Some(track) = parsed.1
    {
        propose(MetadataField::TrackNo, track.to_string(), true);
    }
    if (file.missing(MetadataField::DiscNo) || overwrite(MetadataField::DiscNo))
        && let Some(disc) = parsed.0
    {
        propose(MetadataField::DiscNo, disc.to_string(), true);
    }
    if file.missing(MetadataField::Album) || overwrite(MetadataField::Album) {
        propose(MetadataField::Album, context_album.to_string(), true);
    }
    if (file.missing(MetadataField::Year) || overwrite(MetadataField::Year))
        && let Some(year) = year_hint.as_ref()
    {
        propose(MetadataField::Year, year.clone(), true);
    }
    if file.missing(MetadataField::AlbumArtist)
        && !context_artist.trim().is_empty()
        && file
            .tags
            .artist
            .as_deref()
            .map(|artist| sim(artist, context_artist) > 0.6)
            .unwrap_or(true)
    {
        propose(
            MetadataField::AlbumArtist,
            context_artist.to_string(),
            false,
        );
    }
    changes
}

fn year_hint(dir: &Path, roots: &[PathBuf]) -> Option<String> {
    let root = root_for(dir, roots);
    let mut current = Some(dir);
    while let Some(path) = current {
        if root.as_ref().is_some_and(|root| path == root.as_path()) {
            break;
        }
        if let Some(name) = path.file_name().and_then(|value| value.to_str()) {
            let trimmed = name.trim_start();
            if trimmed.len() >= 4
                && trimmed.as_bytes()[..4].iter().all(u8::is_ascii_digit)
                && trimmed.as_bytes()[4..].starts_with(b"-")
            {
                return Some(trimmed[..4].to_string());
            }
        }
        current = path.parent();
    }
    None
}

fn local_context(probed: &[ProbedFile], roots: &[PathBuf]) -> (String, String) {
    let root = probed
        .first()
        .and_then(|file| root_for(Path::new(&file.path), roots));
    let inputs: Vec<ContextFile<'_>> = probed
        .iter()
        .map(|file| ContextFile {
            path: Path::new(&file.path),
            title: file.tags.title.as_deref(),
            artist: file.tags.artist.as_deref(),
            album: file.tags.album.as_deref(),
            album_artist: file.tags.album_artist.as_deref(),
        })
        .collect();
    album_context(&inputs, root.as_deref())
}

fn search_candidates(
    client: &OnlineClient,
    sources: &[MetadataSource],
    queries: &[String],
    warnings: &mut Vec<String>,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> Vec<AlbumCandidate> {
    let online_sources: Vec<MetadataSource> = sources
        .iter()
        .copied()
        .filter(|source| {
            matches!(
                source,
                MetadataSource::Deezer | MetadataSource::Itunes | MetadataSource::Qq
            )
        })
        .collect();
    let mut tasks: Vec<(MetadataSource, String)> = Vec::new();
    for query in queries {
        for source in &online_sources {
            tasks.push((*source, query.clone()));
        }
    }
    let total_steps = tasks.len();
    if total_steps == 0 {
        return Vec::new();
    }
    progress(ProgressUpdate::new(
        0,
        0,
        0,
        total_steps,
        format!("联网检索 0/{total_steps}（并行请求，超时 10 秒）"),
    ));
    let mut results: Vec<Option<Result<Vec<AlbumCandidate>>>> =
        (0..total_steps).map(|_| None).collect();
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        for (index, (source, query)) in tasks.iter().enumerate() {
            let tx = tx.clone();
            let source = *source;
            let query = query.as_str();
            scope.spawn(move || {
                let result = client.search_albums(source, query);
                let _ = tx.send((index, source, query.to_string(), result));
            });
        }
        drop(tx);
        let mut completed = 0usize;
        for _ in 0..total_steps {
            let Ok((index, source, query, result)) = rx.recv() else {
                break;
            };
            completed += 1;
            progress(ProgressUpdate::new(
                0,
                0,
                completed,
                total_steps,
                format!(
                    "联网检索 {completed}/{total_steps} 完成：{} · {query}",
                    source.as_str()
                ),
            ));
            results[index] = Some(result);
        }
    });
    let mut found = Vec::new();
    let mut seen = HashSet::new();
    for (index, result) in results.into_iter().enumerate() {
        let Some(result) = result else {
            continue;
        };
        let (source, _) = &tasks[index];
        match result {
            Ok(items) => {
                for item in items {
                    let key = (item.source, item.id.clone());
                    if seen.insert(key) {
                        found.push(item);
                    }
                }
            }
            Err(error) => warnings.push(format!("{}: {error}", source.as_str())),
        }
    }
    found
}

#[allow(clippy::too_many_arguments)]
fn choose_best(
    client: &OnlineClient,
    candidates: Vec<AlbumCandidate>,
    artist: &str,
    album: &str,
    durs: &[f64],
    min_score: f32,
    warnings: &mut Vec<String>,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> (
    Option<AlbumCandidate>,
    f32,
    Option<Vec<CandidateTrack>>,
    bool,
) {
    let n_files = durs.len();
    let single_long = n_files == 1 && durs.first().is_some_and(|dur| *dur > 600.0);
    let mut candidates = candidates;
    if single_long {
        candidates.sort_by(|a, b| {
            sim(&base_title(&b.album), &base_title(album))
                .total_cmp(&sim(&base_title(&a.album), &base_title(album)))
        });
    } else {
        candidates.sort_by(|a, b| {
            let key = |c: &AlbumCandidate| {
                let name = sim(&base_title(&c.album), &base_title(album));
                let count = if c.track_count == n_files { 1.0 } else { 0.0 };
                0.6 * name + 0.4 * count
            };
            key(b).total_cmp(&key(a))
        });
    }
    let mut best: Option<(AlbumCandidate, f32, Vec<CandidateTrack>)> = None;
    let mut scored: Vec<(f32, String)> = Vec::new();
    let picks: Vec<AlbumCandidate> = candidates.into_iter().take(5).collect();
    let pick_total = picks.len().max(1);
    let mut fetched: Vec<Option<(AlbumCandidate, Result<Vec<CandidateTrack>>)>> =
        (0..picks.len()).map(|_| None).collect();
    progress(ProgressUpdate::new(
        0,
        0,
        0,
        pick_total,
        format!("读取候选专辑 0/{}（并行请求）", picks.len()),
    ));
    std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        for (pick_index, candidate) in picks.into_iter().enumerate() {
            let tx = tx.clone();
            scope.spawn(move || {
                let mut candidate = candidate;
                let result = client.album_tracks(&mut candidate);
                let _ = tx.send((pick_index, candidate, result));
            });
        }
        drop(tx);
        let mut completed = 0usize;
        for _ in 0..pick_total {
            let Ok((pick_index, candidate, result)) = rx.recv() else {
                break;
            };
            completed += 1;
            progress(ProgressUpdate::new(
                0,
                0,
                completed.min(pick_total),
                pick_total,
                format!(
                    "读取候选专辑 {completed}/{} 完成：{}",
                    pick_total, candidate.album
                ),
            ));
            fetched[pick_index] = Some((candidate, result));
        }
    });
    for (pick_index, item) in fetched.into_iter().enumerate() {
        let Some((candidate, result)) = item else {
            continue;
        };
        let tracks = match result {
            Ok(tracks) => tracks,
            Err(error) => {
                warnings.push(format!(
                    "{} {}: {error}",
                    candidate.source.as_str(),
                    candidate.album
                ));
                continue;
            }
        };
        let _ = pick_index;
        let score = score_candidate(&candidate, artist, album, durs, Some(&tracks)) as f32;
        scored.push((score, base_title(&candidate.album)));
        if best
            .as_ref()
            .is_none_or(|(_, best_score, _)| score > *best_score)
        {
            best = Some((candidate, score, tracks));
        }
    }
    progress(ProgressUpdate::new(
        0,
        0,
        pick_total,
        pick_total,
        "候选专辑评分".into(),
    ));
    let ambiguous = if let Some((_, best_score, _)) = best.as_ref() {
        scored.iter().any(|(score, name)| {
            *score > 0.0
                && (best_score - *score).abs() < 0.02
                && sim(
                    name,
                    scored
                        .iter()
                        .max_by(|a, b| a.0.total_cmp(&b.0))
                        .map(|(_, n)| n.as_str())
                        .unwrap_or(""),
                ) < 0.95
        })
    } else {
        false
    };
    let _ = min_score;
    match best {
        Some((candidate, score, tracks)) => (Some(candidate), score, Some(tracks), ambiguous),
        None => (None, 0.0, None, ambiguous),
    }
}

fn propose_online_changes(
    file: &ProbedFile,
    track: Option<&CandidateTrack>,
    candidate: &AlbumCandidate,
    local: Vec<MetadataFieldChange>,
    options: &MetadataPlanOptions,
) -> Vec<MetadataFieldChange> {
    let mut changes = local;
    let mut put = |field: MetadataField, new: Option<&str>, overwrite_force: bool| {
        let Some(new) = new.map(str::trim).filter(|value| !value.is_empty()) else {
            return;
        };
        let old = file
            .tags
            .field(field)
            .map(str::to_string)
            .filter(|value| !value.trim().is_empty());
        if old.as_deref() == Some(new) {
            return;
        }
        let allowed = old.is_none()
            || options.overwrite.contains(&field)
            || (overwrite_force && options.overwrite.contains(&field));
        if !allowed {
            return;
        }
        let change = MetadataFieldChange {
            field,
            old: old.clone(),
            old_total: file.tags.field_total(field).map(str::to_string),
            new: new.to_string(),
            overwrite: old.is_some(),
        };
        if let Some(existing) = changes.iter_mut().find(|item| item.field == field) {
            if old.is_none() || options.overwrite.contains(&field) {
                *existing = change;
            }
        } else {
            changes.push(change);
        }
    };
    if let Some(track) = track {
        put(MetadataField::Title, Some(&track.title), false);
        put(MetadataField::Artist, Some(&track.artist), false);
        if track.track > 0 {
            put(
                MetadataField::TrackNo,
                Some(&track.track.to_string()),
                false,
            );
        }
        if track.disc > 0 {
            put(MetadataField::DiscNo, Some(&track.disc.to_string()), false);
        }
    }
    put(MetadataField::Album, Some(&candidate.album), false);
    put(MetadataField::Artist, Some(&candidate.artist), false);
    put(MetadataField::Year, Some(&candidate.date), false);
    let artist_now = file
        .tags
        .artist
        .as_deref()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| track.map(|track| track.artist.as_str()))
        .filter(|value| !value.trim().is_empty())
        .or(Some(candidate.artist.as_str()));
    if file.tags.album_artist.is_none() || options.overwrite.contains(&MetadataField::AlbumArtist) {
        put(MetadataField::AlbumArtist, artist_now, false);
    }
    changes
}

#[allow(clippy::too_many_arguments)]
fn finalize_entry(
    folder: &Group,
    probed: &[ProbedFile],
    options: &MetadataPlanOptions,
    roots: &[PathBuf],
    client: Option<&OnlineClient>,
    online_sources: &[MetadataSource],
    cue: bool,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> Result<(MetadataPlanEntry, Option<PlannedFolder>)> {
    let mut warnings = Vec::new();
    progress(ProgressUpdate::new(0, 0, 0, 1, "推断本地上下文".into()));
    let (context_artist, context_album) = local_context(probed, roots);
    let compilation = is_compilation_dir(
        folder
            .dir
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or(""),
    ) && probed.len() > 3;
    if compilation {
        return Ok((
            MetadataPlanEntry {
                folder: folder.key.clone(),
                action: MetadataAction::Skip,
                source: None,
                score: None,
                candidate: None,
                files: Vec::new(),
                reason: Some("自选合集，跳过专辑级匹配".into()),
                reason_code: Some("compilation_skip".into()),
                warnings,
            },
            None,
        ));
    }
    if probed.is_empty() {
        return Ok((
            MetadataPlanEntry {
                folder: folder.key.clone(),
                action: MetadataAction::Skip,
                source: None,
                score: None,
                candidate: None,
                files: Vec::new(),
                reason: Some("没有可读取的音频文件".into()),
                reason_code: Some("no_readable_audio".into()),
                warnings,
            },
            None,
        ));
    }
    let durs: Vec<f64> = probed
        .iter()
        .map(|file| file.duration_ms.unwrap_or(0) as f64 / 1000.0)
        .collect();
    let artists: Vec<String> = probed
        .iter()
        .filter_map(|file| {
            file.tags
                .artist
                .clone()
                .or_else(|| file.tags.album_artist.clone())
        })
        .filter(|value| !value.trim().is_empty())
        .collect();
    let mut artists_unique = Vec::new();
    for artist in artists {
        if !artists_unique.contains(&artist) {
            artists_unique.push(artist);
        }
    }
    let mut queries = build_queries(&context_artist, &context_album, &artists_unique);
    if probed.len() <= 2 {
        queries.truncate(2);
    }

    let mut best: Option<AlbumCandidate> = None;
    let mut best_score = 0.0f32;
    let mut best_tracks: Option<Vec<CandidateTrack>> = None;
    let mut source = MetadataSource::Local;
    let mut ambiguous = false;
    let mut acoustid_per_file: HashMap<String, crate::metadata::providers::AcoustidMatch> =
        HashMap::new();
    let any_writable = !cue && probed.iter().any(|file| file.writable);
    let text_needed = probed.iter().any(|file| {
        let fields = [
            MetadataField::Title,
            MetadataField::Artist,
            MetadataField::Album,
            MetadataField::AlbumArtist,
            MetadataField::TrackNo,
            MetadataField::DiscNo,
            MetadataField::Year,
        ];
        fields
            .iter()
            .any(|field| file.missing(*field) || options.overwrite.contains(field))
    });
    let cover_missing = probed.iter().any(|file| file.missing(MetadataField::Cover));
    let cover_mode_allowed = (options.embed_cover && any_writable) || options.sidecar;
    // Only inspect the local cover header when a cover could actually be
    // written; otherwise skip reading album art for every album in the plan.
    let local_cover_candidate = if cover_missing && cover_mode_allowed {
        local_cover_candidate(&folder.dir)
    } else {
        None
    };
    let local_cover_present = local_cover_candidate.is_some();
    let cover_needed = cover_missing && cover_mode_allowed && !local_cover_present;
    let needs_online = text_needed || cover_needed;
    let online_requested = !online_sources.is_empty() && needs_online;
    if online_requested && let Some(client) = client {
        progress(ProgressUpdate::new(0, 0, 0, 1, "准备联网检索".into()));
        let candidates =
            search_candidates(client, online_sources, &queries, &mut warnings, progress);
        let (candidate, score, tracks, is_ambiguous) = choose_best(
            client,
            candidates,
            &context_artist,
            &context_album,
            &durs,
            options.min_score,
            &mut warnings,
            progress,
        );
        best = candidate;
        best_score = score;
        best_tracks = tracks;
        ambiguous = is_ambiguous;
        if let Some(candidate) = best.as_ref() {
            source = candidate.source;
        }
        if (best.is_none() || best_score < options.min_score || best_score < 0.88)
            && is_cjk(&context_artist)
        {
            progress(ProgressUpdate::new(
                0,
                0,
                0,
                1,
                "按艺人作品集时长兜底".into(),
            ));
        }
        if (best.is_none() || best_score < options.min_score || best_score < 0.88)
            && is_cjk(&context_artist)
            && let Ok(Some((candidate, score, tracks))) =
                discography_match(client, &context_artist, &durs)
            && score > f64::from(best_score)
        {
            best = Some(candidate.clone());
            best_score = score as f32;
            best_tracks = Some(tracks);
            source = candidate.source;
            ambiguous = false;
        }
        // Optional AcoustID per-file fallback.
        if online_sources.contains(&MetadataSource::Acoustid)
            && let Some(key) = crate::metadata::providers::key_from_environment()
            && (best.is_none() || best_score < options.min_score || probed.len() <= 2)
        {
            let fp_total = probed.len().max(1);
            for (fp_index, file) in probed.iter().enumerate() {
                progress(ProgressUpdate::new(
                    0,
                    0,
                    fp_index,
                    fp_total,
                    format!("声纹匹配 {}/{}", fp_index + 1, fp_total),
                ));
                if let Ok(Some(hit)) = acoustid_lookup(Path::new(&file.path), &key) {
                    acoustid_per_file.insert(file.path.clone(), hit);
                }
            }
            let hits = acoustid_per_file.len();
            if hits > 0 && hits * 2 >= probed.len() {
                let mut votes: HashMap<(String, String), usize> = HashMap::new();
                for hit in acoustid_per_file.values() {
                    *votes
                        .entry((hit.artist.clone(), hit.album.clone()))
                        .or_insert(0) += 1;
                }
                if let Some(((artist, album), count)) =
                    votes.into_iter().max_by_key(|(_, count)| *count)
                    && !album.trim().is_empty()
                {
                    let candidate = AlbumCandidate {
                        source: MetadataSource::Acoustid,
                        id: String::new(),
                        album,
                        artist,
                        track_count: 0,
                        cover: None,
                        date: String::new(),
                    };
                    best = Some(candidate);
                    best_score = (count as f32 / probed.len() as f32 * 100.0).round() / 100.0;
                    best_tracks = None;
                    source = MetadataSource::Acoustid;
                    ambiguous = false;
                }
            }
        }
    }

    let album_level = best.is_some()
        && (source == MetadataSource::Acoustid || best_score >= options.min_score)
        && !ambiguous;
    if online_requested && !album_level && ambiguous {
        return Ok((
            MetadataPlanEntry {
                folder: folder.key.clone(),
                action: MetadataAction::Skip,
                source: best.as_ref().map(|candidate| candidate.source),
                score: best.is_some().then_some(best_score),
                candidate: best.as_ref().map(candidate_dto),
                files: Vec::new(),
                reason: Some("候选证据接近，无法确定匹配".into()),
                reason_code: Some("ambiguous".into()),
                warnings,
            },
            None,
        ));
    }
    if !album_level {
        // Keep deterministic local proposals even when online matching fails
        // or was not requested; the source stays clearly labelled as Local.
        best = None;
        best_score = 0.0;
        best_tracks = None;
        source = MetadataSource::Local;
    }

    let cover_for_entry: Option<PlannedCover> = if cover_missing && cover_mode_allowed {
        let source_cover = if let Some(candidate) = best.as_ref()
            && album_level
            && let Some(url) = candidate.cover.clone()
            && let Some(client) = client
        {
            progress(ProgressUpdate::new(0, 0, 0, 1, "下载封面".into()));
            client.fetch_cover(&url).ok().and_then(|bytes| {
                image_mime(&bytes).map(|mime| PlannedCover {
                    hash: hash_bytes(&bytes),
                    bytes,
                    mime: mime.to_string(),
                    source: url,
                })
            })
        } else {
            None
        };
        source_cover.or_else(|| {
            local_cover_candidate
                .as_ref()
                .and_then(|(path, mime)| read_local_cover(path, mime))
                .map(|(bytes, mime, source)| PlannedCover {
                    hash: hash_bytes(&bytes),
                    bytes,
                    mime,
                    source,
                })
        })
    } else {
        None
    };

    // Sidecar cover.jpg never edits audio tags, so it is also allowed for
    // read-only/CUE/unsupported-format albums (special cover handling).
    let sidecar = if options.sidecar
        && cover_for_entry.is_some()
        && !folder.dir.join("cover.jpg").exists()
        && (album_level || local_cover_present)
    {
        cover_for_entry.as_ref().map(|cover| PlannedSidecar {
            path: folder.dir.join("cover.jpg").to_string_lossy().into_owned(),
            bytes: cover.bytes.clone(),
            source: cover.source.clone(),
            hash: cover.hash.clone(),
        })
    } else {
        None
    };
    let align_files: Vec<LocalAlignFile> = probed
        .iter()
        .enumerate()
        .map(|(index, file)| {
            let stem = Path::new(&file.path)
                .file_stem()
                .and_then(|value| value.to_str())
                .unwrap_or("");
            let (fallback_disc, fallback_track, _) = parse_and_clean(stem);
            let tag_track = file
                .tags
                .track_no
                .as_deref()
                .map(crate::metadata::matching::parse_leading_u32)
                .filter(|value| *value > 0);
            let tag_disc = file
                .tags
                .disc_no
                .as_deref()
                .map(crate::metadata::matching::parse_leading_u32)
                .filter(|value| *value > 0);
            LocalAlignFile {
                index,
                duration_s: file.duration_ms.unwrap_or(0) as f64 / 1000.0,
                disc: tag_disc.or(fallback_disc).unwrap_or(1),
                track: tag_track.or(fallback_track).unwrap_or(0),
            }
        })
        .collect();
    let pairs: HashMap<usize, usize> = if album_level {
        if let Some(tracks) = best_tracks.as_ref() {
            align(&align_files, tracks).into_iter().collect()
        } else {
            HashMap::new()
        }
    } else {
        HashMap::new()
    };
    let single_long = probed.len() == 1 && durs.first().is_some_and(|dur| *dur > 600.0);

    progress(ProgressUpdate::new(0, 0, 0, 1, "整理补全变更".into()));
    let year = year_hint(&folder.dir, roots);
    let mut public_files = Vec::new();
    let mut planned_files = Vec::new();
    let mut file_changes = 0usize;
    let mut unsupported_seen = false;
    for (index, file) in probed.iter().enumerate() {
        let stem = Path::new(&file.path)
            .file_stem()
            .and_then(|value| value.to_str())
            .unwrap_or("");
        let parsed = parse_and_clean(stem);
        let local = local_changes(
            file,
            &parsed,
            &context_album,
            &context_artist,
            year.clone(),
            options,
        );
        let changes = if album_level {
            let tracks = best_tracks.as_ref();
            let track = if single_long {
                None
            } else {
                pairs
                    .get(&index)
                    .and_then(|track_index| tracks.and_then(|tracks| tracks.get(*track_index)))
            };
            let candidate = best.as_ref().expect("album_level implies candidate");
            if source == MetadataSource::Acoustid {
                let mut changes = local;
                let push = |changes: &mut Vec<MetadataFieldChange>,
                            field: MetadataField,
                            value: &str| {
                    let value = value.trim();
                    if value.is_empty() {
                        return;
                    }
                    let old = file
                        .tags
                        .field(field)
                        .map(str::to_string)
                        .filter(|value| !value.trim().is_empty());
                    if old.is_some() && !options.overwrite.contains(&field) {
                        return;
                    }
                    if old.as_deref() == Some(value) {
                        return;
                    }
                    let change = MetadataFieldChange {
                        field,
                        old,
                        old_total: file.tags.field_total(field).map(str::to_string),
                        new: value.to_string(),
                        overwrite: file.tags.field(field).is_some(),
                    };
                    if let Some(existing) = changes.iter_mut().find(|item| item.field == field) {
                        *existing = change;
                    } else {
                        changes.push(change);
                    }
                };
                if let Some(hit) = acoustid_per_file.get(&file.path) {
                    push(&mut changes, MetadataField::Title, &hit.title);
                    push(&mut changes, MetadataField::Artist, &hit.artist);
                }
                if let Some(candidate) = best.as_ref() {
                    let album_ok = probed.len() > 2
                        || sim(&base_title(&candidate.album), &base_title(&context_album)) >= 0.5;
                    if album_ok {
                        push(&mut changes, MetadataField::Album, &candidate.album);
                    }
                }
                changes
            } else {
                propose_online_changes(file, track, candidate, local, options)
            }
        } else {
            local
        };
        let writable = file.writable && !cue;
        let read_only_warning = if cue {
            "仅预览，不写入音频标签（CUE 虚拟曲目共享媒体文件）"
        } else {
            "仅预览，不写入音频标签（格式不支持写入）"
        };
        let mut file_cover = None;
        if let Some(cover) = cover_for_entry.as_ref()
            && file.missing(MetadataField::Cover)
            && options.embed_cover
            && writable
        {
            file_cover = Some(cover.clone());
        }
        if !writable {
            unsupported_seen = true;
        }
        let has_work = writable && (!changes.is_empty() || file_cover.is_some());
        if writable && !changes.is_empty() {
            file_changes += changes.len();
        }
        let before_hash = String::new();
        let public_cover = if let Some(cover) = file_cover.as_ref() {
            Some(MetadataCoverPlan {
                action: "embed".into(),
                reason: if file.missing(MetadataField::Cover) {
                    None
                } else {
                    Some("已有封面，保留".into())
                },
                source: Some(cover.source.clone()),
            })
        } else if !writable && file.missing(MetadataField::Cover) {
            if let Some(cover) = cover_for_entry.as_ref() {
                if sidecar.is_some() {
                    Some(MetadataCoverPlan {
                        action: "sidecar".into(),
                        reason: Some(format!("{read_only_warning}，只写 cover.jpg")),
                        source: Some(cover.source.clone()),
                    })
                } else {
                    Some(MetadataCoverPlan {
                        action: "skip".into(),
                        reason: Some(format!(
                            "{read_only_warning}；开启「写入 cover.jpg」可只补封面"
                        )),
                        source: Some(cover.source.clone()),
                    })
                }
            } else {
                Some(MetadataCoverPlan {
                    action: "skip".into(),
                    reason: Some(format!(
                        "{read_only_warning}；开启「写入 cover.jpg」可只补封面"
                    )),
                    source: None,
                })
            }
        } else {
            None
        };
        if !writable {
            warnings.push(format!("{}: {read_only_warning}", file.path));
        }
        public_files.push(MetadataFilePlan {
            path: file.path.clone(),
            format: file.format.clone(),
            writable,
            // Non-writable files still expose proposed gaps so the UI/CLI can
            // display what would be filled; apply only uses `planned_files`.
            changes: changes.clone(),
            cover: public_cover,
            warnings: if !writable {
                vec![read_only_warning.into()]
            } else {
                Vec::new()
            },
        });
        if has_work {
            planned_files.push(PlannedFile {
                path: file.path.clone(),
                format: file.format.clone(),
                before_size: file.size,
                before_mtime: file.mtime,
                before_hash,
                changes,
                cover: file_cover,
            });
        }
    }

    if sidecar.is_some()
        && options.embed_cover
        && let Some(entry_file) = public_files.iter_mut().find(|file| {
            file.cover
                .as_ref()
                .is_some_and(|cover| cover.action == "embed")
        })
    {
        entry_file.cover = Some(MetadataCoverPlan {
            action: "sidecar".into(),
            reason: None,
            source: sidecar.as_ref().map(|sidecar| sidecar.source.clone()),
        });
    }

    let has_any_change = sidecar.is_some()
        || file_changes > 0
        || planned_files
            .iter()
            .any(|file| !file.changes.is_empty() || file.cover.is_some());
    if !has_any_change {
        return Ok((
            MetadataPlanEntry {
                folder: folder.key.clone(),
                action: MetadataAction::Skip,
                source: if best.is_some() { Some(source) } else { None },
                score: best.is_some().then_some(best_score),
                candidate: best.as_ref().map(candidate_dto),
                files: public_files,
                reason: Some(if cue {
                    "CUE 虚拟曲目仅只读显示，不写音频标签；可开启写入 cover.jpg 仅补封面".into()
                } else if unsupported_seen && planned_files.is_empty() {
                    "格式不支持写入（仅只读显示缺失项，可开启写入 cover.jpg 仅补封面）".into()
                } else if best.is_none() && online_requested {
                    "分数不足或无法匹配".into()
                } else {
                    "没有需要补全的字段".into()
                }),
                reason_code: Some(if cue {
                    "cue_span_unsupported".into()
                } else if unsupported_seen && planned_files.is_empty() {
                    "unsupported_format".into()
                } else if best.is_none() && online_requested {
                    "score_too_low".into()
                } else {
                    "no_changes".into()
                }),
                warnings,
            },
            None,
        ));
    }

    if cue && sidecar.is_some() {
        warnings.push("CUE 专辑仅写入 cover.jpg，不修改音频标签".into());
    }
    let planned_folder = PlannedFolder {
        folder: folder.key.clone(),
        files: planned_files,
        sidecar,
    };
    Ok((
        MetadataPlanEntry {
            folder: folder.key.clone(),
            action: MetadataAction::Apply,
            source: Some(source),
            score: best.as_ref().map(|_| best_score),
            candidate: best.as_ref().map(candidate_dto),
            files: public_files,
            reason: None,
            reason_code: None,
            warnings,
        },
        Some(planned_folder),
    ))
}

fn candidate_dto(candidate: &AlbumCandidate) -> MetadataCandidate {
    MetadataCandidate {
        artist: candidate.artist.clone(),
        album: candidate.album.clone(),
        date: candidate.date.clone(),
        cover_source: candidate.cover.clone(),
        track_count: candidate.track_count,
    }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Track;
    use std::fs;

    fn temp_base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!(
            "v1vid-metadata-plan-{}-{}-{}",
            std::process::id(),
            name,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&base).unwrap();
        base
    }

    fn write_wav(path: &Path) {
        // Minimal valid PCM WAV with one second of silence. Enough for lofty
        // to parse a WAV container and for scanner/rescan tests.
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let sample_rate = 8000u32;
        let channels = 1u16;
        let bits = 16u16;
        let samples = sample_rate;
        let data_len = samples * u32::from(channels) * u32::from(bits) / 8;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + data_len).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16u32.to_le_bytes());
        bytes.extend_from_slice(&1u16.to_le_bytes());
        bytes.extend_from_slice(&channels.to_le_bytes());
        bytes.extend_from_slice(&sample_rate.to_le_bytes());
        bytes.extend_from_slice(
            &(sample_rate * u32::from(channels) * u32::from(bits) / 8).to_le_bytes(),
        );
        bytes.extend_from_slice(&(channels * bits / 8).to_le_bytes());
        bytes.extend_from_slice(&bits.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&data_len.to_le_bytes());
        bytes.resize(bytes.len() + data_len as usize, 0);
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn inventory_reports_raw_missing_fields_and_local_plan_fills_blanks() {
        let base = temp_base("local");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let first = album.join("01 - First Song.wav");
        let second = album.join("02 - Second Song.wav");
        write_wav(&first);
        write_wav(&second);
        let db = Db::open(&base.join("library.db")).unwrap();
        for song in [&first, &second] {
            let track = crate::scan::read_track(song, Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
        assert_eq!(inventory.files, 2);
        assert_eq!(inventory.missing.title, 2);
        assert_eq!(inventory.missing.album, 2);
        assert_eq!(inventory.missing.track_no, 2);

        let plan = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(plan.public.entries.len(), 1);
        assert_eq!(plan.public.entries[0].action, MetadataAction::Apply);
        let changes = &plan.folders[0].files[0].changes;
        assert!(
            changes
                .iter()
                .any(|c| c.field == MetadataField::Title && c.new == "First Song")
        );
        assert!(
            changes
                .iter()
                .any(|c| c.field == MetadataField::Album && c.new == "Album")
        );
        assert!(
            changes
                .iter()
                .any(|c| c.field == MetadataField::TrackNo && c.new == "1")
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn cue_album_is_skipped_not_planned() {
        let base = temp_base("cue");
        let root = base.join("music");
        let album = root.join("Album");
        let media = album.join("album.wav");
        write_wav(&media);
        let db = Db::open(&base.join("library.db")).unwrap();
        db.upsert_track(&Track {
            path: format!("{}#cue1", media.to_string_lossy()),
            media_path: Some(media.to_string_lossy().into_owned()),
            title: "Span".into(),
            album: "Album".into(),
            cue_start_ms: Some(0),
            cue_end_ms: Some(1000),
            ..Track::default()
        })
        .unwrap();
        let plan = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            plan.public.entries[0].reason_code.as_deref(),
            Some("cue_span_unsupported")
        );
        assert!(plan.folders.is_empty());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn online_field_changes_only_overwrite_when_whitelisted() {
        let file = ProbedFile {
            path: "/music/Artist/Album/01 - Track.wav".into(),
            format: "wav".into(),
            writable: true,
            readable: true,
            size: 1,
            mtime: 1,
            duration_ms: Some(1000),
            tags: crate::metadata::probe::RawTags {
                title: Some("Original".into()),
                ..Default::default()
            },
            has_cover: false,
        };
        let candidate = AlbumCandidate {
            source: MetadataSource::Deezer,
            id: "1".into(),
            album: "Album".into(),
            artist: "Artist".into(),
            track_count: 1,
            cover: None,
            date: "2020".into(),
        };
        let track = CandidateTrack {
            title: "Track".into(),
            artist: "Artist".into(),
            duration_s: 1.0,
            track: 1,
            disc: 1,
        };
        let keep = propose_online_changes(
            &file,
            Some(&track),
            &candidate,
            Vec::new(),
            &MetadataPlanOptions::default(),
        );
        assert!(
            !keep
                .iter()
                .any(|change| change.field == MetadataField::Title)
        );
        assert!(
            keep.iter()
                .any(|change| change.field == MetadataField::Album)
        );

        let overwrite = MetadataPlanOptions {
            overwrite: vec![MetadataField::Title],
            ..MetadataPlanOptions::default()
        };
        let replaced =
            propose_online_changes(&file, Some(&track), &candidate, Vec::new(), &overwrite);
        let title = replaced
            .iter()
            .find(|change| change.field == MetadataField::Title)
            .unwrap();
        assert_eq!(title.old.as_deref(), Some("Original"));
        assert_eq!(title.new, "Track");
        assert!(title.overwrite);
    }

    #[test]
    fn plan_token_changes_when_planned_file_changes() {
        let base = temp_base("token");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let song = album.join("01 - Song.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let first = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        // Rewrite bytes while keeping the file a valid WAV and making the
        // planned hash/size observably different.
        let file = fs::OpenOptions::new().write(true).open(&song).unwrap();
        file.set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000))
            .unwrap();
        drop(file);
        let second = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        assert_ne!(first.public.token, second.public.token);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn parallel_plan_prerequisites_hash_all_planned_files_deterministically() {
        let base = temp_base("parallel-hash");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let first = album.join("01 - First.wav");
        let second = album.join("02 - Second.wav");
        write_wav(&first);
        write_wav(&second);
        let db = Db::open(&base.join("library.db")).unwrap();
        for song in [&first, &second] {
            let track = crate::scan::read_track(song, Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        let options = MetadataPlanOptions::default();
        let first_plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
        let planned: Vec<_> = first_plan
            .folders
            .iter()
            .flat_map(|folder| folder.files.iter())
            .collect();
        assert_eq!(planned.len(), 2);
        for file in &planned {
            assert_eq!(file.before_hash, hash_file(Path::new(&file.path)).unwrap());
            assert!(!file.before_hash.is_empty());
        }
        let second_plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
        assert_eq!(first_plan.public.token, second_plan.public.token);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inventory_and_plan_report_progress_until_completion() {
        let base = temp_base("progress");
        let root = base.join("music");
        let song = root.join("Artist").join("Album").join("01 - Song.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();

        let mut inventory_updates = Vec::new();
        inventory_with_progress(&db, std::slice::from_ref(&root), None, &mut |update| {
            inventory_updates.push((update.done, update.total, update.current));
        })
        .unwrap();
        assert!(!inventory_updates.is_empty());
        assert!(
            inventory_updates
                .windows(2)
                .all(|pair| pair[0].0 <= pair[1].0)
        );
        let last = inventory_updates.last().unwrap();
        assert_eq!(last.0, last.1);
        assert_eq!(last.1, 1);
        assert!(last.2.contains("盘点完成"));

        let mut plan_updates = Vec::new();
        build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |update| {
                plan_updates.push((update.done, update.total, update.current));
            },
        )
        .unwrap();
        assert!(!plan_updates.is_empty());
        assert!(plan_updates.windows(2).all(|pair| pair[0].0 <= pair[1].0));
        let last = plan_updates.last().unwrap();
        assert_eq!(last.0, last.1);
        assert_eq!(last.1, 1);
        assert!(
            plan_updates
                .iter()
                .any(|(_, _, label)| label.contains("读取标签"))
        );
        assert!(
            plan_updates
                .iter()
                .any(|(_, _, label)| label.contains("整理补全变更"))
        );
        let _ = fs::remove_dir_all(&base);
    }

    fn tag_file_complete(path: &Path) {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::picture::{MimeType, Picture, PictureType};
        use lofty::tag::{ItemKey, Tag, TagExt};
        let tagged = lofty::read_from_path(path).unwrap();
        let tag_type = tagged.primary_tag_type();
        let mut tag = tagged
            .primary_tag()
            .cloned()
            .unwrap_or_else(|| Tag::new(tag_type));
        for (key, value) in [
            (ItemKey::TrackTitle, "Complete Song"),
            (ItemKey::TrackArtist, "Complete Artist"),
            (ItemKey::AlbumTitle, "Complete Album"),
            (ItemKey::AlbumArtist, "Complete Artist"),
            (ItemKey::TrackNumber, "1"),
            (ItemKey::TrackTotal, "1"),
            (ItemKey::DiscNumber, "1"),
            (ItemKey::DiscTotal, "1"),
            (ItemKey::RecordingDate, "2020-01-02"),
            (ItemKey::Genre, "Test"),
        ] {
            tag.insert_text(key, value.to_string());
        }
        let png = include_bytes!("../../../../assets/icon/v1vid-16.png");
        tag.push_picture(
            Picture::unchecked(png.to_vec())
                .pic_type(PictureType::CoverFront)
                .mime_type(MimeType::Png)
                .description("Front Cover")
                .build(),
        );
        tag.save_to_path(path, WriteOptions::default()).unwrap();
    }

    #[test]
    fn complete_directory_skips_online_queries_even_when_online_enabled() {
        let base = temp_base("skip-online");
        let root = base.join("music");
        let album = root.join("Complete Artist").join("Complete Album");
        let song = album.join("01 - Complete Song.wav");
        write_wav(&song);
        tag_file_complete(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let client = OnlineClient::new(base.join("cache"));
        let options = MetadataPlanOptions {
            sources: vec![
                MetadataSource::Deezer,
                MetadataSource::Itunes,
                MetadataSource::Qq,
            ],
            ..MetadataPlanOptions::default()
        };
        let started = std::time::Instant::now();
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &options,
            Some(&client),
            &mut |_| {},
        )
        .unwrap();
        assert!(
            started.elapsed() < std::time::Duration::from_secs(2),
            "complete directory should not wait on providers"
        );
        let entry = &plan.public.entries[0];
        assert_eq!(entry.action, MetadataAction::Skip);
        assert_eq!(entry.reason_code.as_deref(), Some("no_changes"));
        assert!(entry.source.is_none());
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn malformed_sibling_is_skipped_with_warning_without_blocking_valid_file() {
        let base = temp_base("bad-sibling");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let good = album.join("01 - Good Song.wav");
        let bad = album.join("02 - Broken.flac");
        write_wav(&good);
        fs::write(&bad, b"not a flac file").unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&good, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        db.upsert_track(&Track {
            path: bad.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();
        let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
        assert_eq!(inventory.files, 1);
        assert!(
            inventory
                .skipped
                .iter()
                .any(|item| item.contains("unreadable"))
        );
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let entry = &plan.public.entries[0];
        assert_eq!(entry.action, MetadataAction::Apply);
        assert!(
            entry
                .warnings
                .iter()
                .any(|warning| warning.contains("unreadable")),
            "{:?}",
            entry.warnings
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unicode_and_emoji_names_plan_without_panicking() {
        let base = temp_base("unicode");
        let root = base.join("music");
        let album = root.join("音乐人🎵").join("专辑（测试）");
        let song = album.join("01 - 晴天 🌧.wav");
        write_wav(&song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let entry = &plan.public.entries[0];
        assert_eq!(entry.action, MetadataAction::Apply);
        let file = &entry.files[0];
        assert!(file.changes.iter().any(|change| {
            change.field == MetadataField::Title && change.new.contains("晴天")
        }));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn only_filter_and_compilation_directory_skip_work() {
        let base = temp_base("only-compilation");
        let root = base.join("music");
        let keep = root.join("Artist").join("Keep Album");
        let skip = root.join("Artist").join("单曲及未收录发行");
        let keep_song = keep.join("01 - Keep.wav");
        write_wav(&keep_song);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&keep_song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let options = MetadataPlanOptions {
            only: Some("Keep Album".into()),
            ..MetadataPlanOptions::default()
        };
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &options,
            None,
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(plan.public.entries.len(), 1);
        assert!(plan.public.entries[0].folder.contains("Keep Album"));

        for index in 1..=4 {
            write_wav(&skip.join(format!("{index:02} - Track.wav")));
        }
        for entry in std::fs::read_dir(&skip).unwrap().flatten() {
            let track = crate::scan::read_track(&entry.path(), Default::default()).unwrap();
            db.upsert_track(&track).unwrap();
        }
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let compilation = plan
            .public
            .entries
            .iter()
            .find(|entry| entry.folder.contains("单曲"))
            .unwrap();
        assert_eq!(compilation.action, MetadataAction::Skip);
        assert_eq!(compilation.reason_code.as_deref(), Some("compilation_skip"));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn local_overwrite_whitelist_only_replaces_existing_title_when_requested() {
        use lofty::config::WriteOptions;
        use lofty::file::TaggedFileExt;
        use lofty::tag::{ItemKey, Tag, TagExt};

        let base = temp_base("local-overwrite");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        let song = album.join("01 - Filename Title.wav");
        write_wav(&song);
        {
            let tagged = lofty::read_from_path(&song).unwrap();
            let tag_type = tagged.primary_tag_type();
            let mut tag = tagged
                .primary_tag()
                .cloned()
                .unwrap_or_else(|| Tag::new(tag_type));
            tag.insert_text(ItemKey::TrackTitle, "Existing Title".into());
            tag.save_to_path(&song, WriteOptions::default()).unwrap();
        }
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&song, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let default = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let file = &default.public.entries[0].files[0];
        assert!(
            !file
                .changes
                .iter()
                .any(|change| change.field == MetadataField::Title),
            "{:?}",
            file.changes
        );
        let overwrite = MetadataPlanOptions {
            overwrite: vec![MetadataField::Title],
            ..MetadataPlanOptions::default()
        };
        let replaced = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &overwrite,
            None,
            &mut |_| {},
        )
        .unwrap();
        let title = replaced.public.entries[0].files[0]
            .changes
            .iter()
            .find(|change| change.field == MetadataField::Title)
            .unwrap();
        assert_eq!(title.old.as_deref(), Some("Existing Title"));
        assert_eq!(title.new, "Filename Title");
        assert!(title.overwrite);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn missing_indexed_file_is_reported_without_blocking_other_albums() {
        let base = temp_base("missing-indexed");
        let root = base.join("music");
        let good_album = root.join("Artist").join("Good");
        let good = good_album.join("01 - Good.wav");
        write_wav(&good);
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&good, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let missing = root.join("Artist").join("Gone").join("01 - Gone.wav");
        db.upsert_track(&Track {
            path: missing.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();
        let inventory = inventory(&db, std::slice::from_ref(&root), None).unwrap();
        assert_eq!(inventory.files, 1);
        assert!(inventory.skipped.iter().any(|item| item.contains("Gone")));
        let plan = build_plan_with_progress(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
            &mut |_| {},
        )
        .unwrap();
        let gone = plan
            .public
            .entries
            .iter()
            .find(|entry| entry.folder.contains("Gone"))
            .unwrap();
        assert_eq!(gone.action, MetadataAction::Skip);
        assert_eq!(gone.reason_code.as_deref(), Some("no_readable_audio"));
        assert!(
            plan.public
                .entries
                .iter()
                .any(|entry| entry.folder.contains("Good") && entry.action == MetadataAction::Apply)
        );
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore = "manual local-plan smoke test on a copied library DB"]
    fn live_local_plan_from_database_smoke() {
        let db_path = std::env::var("V1VID_SMOKE_DB").expect("V1VID_SMOKE_DB");
        let root =
            std::path::PathBuf::from(std::env::var("V1VID_SMOKE_ROOT").expect("V1VID_SMOKE_ROOT"));
        let db = Db::open(std::path::Path::new(&db_path)).unwrap();
        let started = std::time::Instant::now();
        let mut updates = 0usize;
        let mut last_bucket = 0usize;
        let plan = build_plan_with_progress(
            &db,
            &[root],
            &MetadataPlanOptions::default(),
            None,
            &mut |update| {
                updates += 1;
                let bucket = (update.done * 10).checked_div(update.total).unwrap_or(0);
                if bucket > last_bucket || updates == 1 {
                    last_bucket = bucket;
                    println!(
                        "目录 {}/{} · 阶段 {}/{} · {}",
                        update.done,
                        update.total,
                        update.stage_done,
                        update.stage_total,
                        update.current
                    );
                }
            },
        )
        .unwrap();
        println!(
            "local plan: {} entries, changed files {}, changes {}, covers {}, skipped {}, elapsed {:?}, updates {}",
            plan.public.entries.len(),
            plan.public.summary.changed_files,
            plan.public.summary.field_changes,
            plan.public.summary.covers,
            plan.public.summary.skipped,
            started.elapsed(),
            updates
        );
        assert!(!plan.public.entries.is_empty());
    }

    #[test]
    #[ignore = "manual smoke test; set V1VID_SMOKE_ALBUM_DIR to a read-only album folder"]
    fn live_online_plan_smoke() {
        let dir = std::env::var("V1VID_SMOKE_ALBUM_DIR").expect("V1VID_SMOKE_ALBUM_DIR");
        let dir = PathBuf::from(dir);
        let root = std::env::var("V1VID_SMOKE_ROOT")
            .map(PathBuf::from)
            .unwrap_or_else(|_| dir.parent().unwrap_or(&dir).to_path_buf());
        let base = temp_base("live-smoke");
        let db = Db::open(&base.join("library.db")).unwrap();
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_file()
                && crate::scan::is_audio(&path)
                && let Some(track) = crate::scan::read_track(&path, Default::default())
            {
                db.upsert_track(&track).unwrap();
            }
        }
        let cache = base.join("cache");
        let client = OnlineClient::new(cache);
        let options = MetadataPlanOptions {
            sources: vec![
                MetadataSource::Deezer,
                MetadataSource::Itunes,
                MetadataSource::Qq,
            ],
            overwrite: vec![MetadataField::Title],
            ..MetadataPlanOptions::default()
        };
        let plan = build_plan(&db, &[root], &options, Some(&client)).unwrap();
        println!("{}", serde_json::to_string_pretty(&plan.public).unwrap());
        assert_eq!(plan.public.entries.len(), 1);
        assert_ne!(plan.public.entries[0].source, Some(MetadataSource::Local));
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn inventory_skips_unreadable_and_does_not_write_files() {
        let base = temp_base("readonly");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        fs::create_dir_all(&album).unwrap();
        let bad = album.join("01 - bad.wav");
        fs::write(&bad, b"broken").unwrap();
        let before = fs::read(&bad).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        db.upsert_track(&Track {
            path: bad.to_string_lossy().into_owned(),
            ..Track::default()
        })
        .unwrap();
        let inv = inventory(&db, std::slice::from_ref(&root), None).unwrap();
        assert_eq!(inv.files, 0);
        assert!(inv.skipped.iter().any(|item| item.contains("unreadable")));
        assert_eq!(fs::read(&bad).unwrap(), before);
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn unsupported_format_shows_missing_fields_read_only() {
        let base = temp_base("unsupported-display");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        std::fs::create_dir_all(&album).unwrap();
        // WavPack (APEv2) is readable but not writable by metadata completion.
        let media = album.join("01 - Song.wv");
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        std::fs::copy(&corpus, &media).unwrap();
        let before = std::fs::read(&media).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&media, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let plan = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        assert!(
            plan.folders.is_empty(),
            "unsupported format must not be writable"
        );
        let entry = &plan.public.entries[0];
        assert_eq!(entry.reason_code.as_deref(), Some("unsupported_format"));
        let file = &entry.files[0];
        assert!(!file.writable);
        assert!(
            !file.changes.is_empty(),
            "missing fields should still be displayed for unsupported formats"
        );
        assert!(
            file.changes
                .iter()
                .any(|change| change.field == MetadataField::Title),
            "{:?}",
            file.changes
        );
        assert!(
            file.warnings
                .iter()
                .any(|warning| warning.contains("仅预览"))
        );
        assert_eq!(std::fs::read(&media).unwrap(), before);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn unsupported_format_album_can_still_plan_cover_sidecar_only() {
        let base = temp_base("unsupported-sidecar");
        let root = base.join("music");
        let album = root.join("Artist").join("Album");
        std::fs::create_dir_all(&album).unwrap();
        let media = album.join("01 - Song.wv");
        let corpus =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fuzz/corpus/wavpack/tone.wv");
        std::fs::copy(&corpus, &media).unwrap();
        let before = std::fs::read(&media).unwrap();
        // Existing folder.jpg is used as local cover source; with sidecar on,
        // cover.jpg can be added without touching the audio file.
        let mut cover_bytes = vec![0xFF, 0xD8];
        cover_bytes.extend_from_slice(&[0xAB; 128]);
        std::fs::write(album.join("folder.jpg"), &cover_bytes).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        let track = crate::scan::read_track(&media, Default::default()).unwrap();
        db.upsert_track(&track).unwrap();
        let options = MetadataPlanOptions {
            sidecar: true,
            ..MetadataPlanOptions::default()
        };
        let plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
        let entry = &plan.public.entries[0];
        assert_eq!(entry.action, MetadataAction::Apply, "{entry:?}");
        assert_eq!(plan.public.summary.changed_files, 0);
        assert_eq!(plan.public.summary.covers, 1);
        assert!(plan.folders[0].files.is_empty());
        let sidecar = plan.folders[0].sidecar.as_ref().unwrap();
        assert!(sidecar.path.ends_with("cover.jpg"));
        assert_eq!(sidecar.bytes, cover_bytes);
        assert_eq!(
            entry.files[0]
                .cover
                .as_ref()
                .map(|cover| cover.action.as_str()),
            Some("sidecar")
        );
        assert!(
            entry.files[0]
                .changes
                .iter()
                .any(|change| change.field == MetadataField::Title)
        );
        let journal = crate::metadata::job::apply_plan_blocking(
            &db,
            &plan,
            &base.join("metadata"),
            Default::default(),
        )
        .unwrap();
        assert_eq!(journal.state, "applied");
        assert_eq!(std::fs::read(album.join("cover.jpg")).unwrap(), cover_bytes);
        assert_eq!(std::fs::read(&media).unwrap(), before);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn cue_inventory_and_plan_show_read_only_and_sidecar_special() {
        let base = temp_base("cue-display");
        let root = base.join("music");
        let album = root.join("Album");
        std::fs::create_dir_all(&album).unwrap();
        let media = album.join("album.wav");
        write_wav(&media);
        let mut cover_bytes = vec![0xFF, 0xD8];
        cover_bytes.extend_from_slice(&[0xCD; 64]);
        std::fs::write(album.join("folder.jpg"), &cover_bytes).unwrap();
        let original = std::fs::read(&media).unwrap();
        let db = Db::open(&base.join("library.db")).unwrap();
        db.upsert_track(&Track {
            path: format!("{}#cue1", media.to_string_lossy()),
            media_path: Some(media.to_string_lossy().into_owned()),
            title: "Span".into(),
            album: "Album".into(),
            cue_start_ms: Some(0),
            cue_end_ms: Some(1000),
            ..Track::default()
        })
        .unwrap();
        let inv = inventory(&db, std::slice::from_ref(&root), None).unwrap();
        let folder = &inv.folders_detail[0];
        assert!(!folder.writable);
        assert_eq!(
            folder.skip_reason_code.as_deref(),
            Some("cue_span_unsupported")
        );
        assert!(folder.missing.title > 0, "{folder:?}");
        let plan = build_plan(
            &db,
            std::slice::from_ref(&root),
            &MetadataPlanOptions::default(),
            None,
        )
        .unwrap();
        assert_eq!(
            plan.public.entries[0].reason_code.as_deref(),
            Some("cue_span_unsupported")
        );
        assert!(!plan.public.entries[0].files[0].writable);
        assert!(plan.folders.is_empty());

        let options = MetadataPlanOptions {
            sidecar: true,
            ..MetadataPlanOptions::default()
        };
        let plan = build_plan(&db, std::slice::from_ref(&root), &options, None).unwrap();
        assert_eq!(plan.public.entries[0].action, MetadataAction::Apply);
        assert!(plan.folders[0].files.is_empty());
        assert!(plan.folders[0].sidecar.is_some());
        let journal = crate::metadata::job::apply_plan_blocking(
            &db,
            &plan,
            &base.join("metadata"),
            Default::default(),
        )
        .unwrap();
        assert_eq!(journal.state, "applied");
        assert!(album.join("cover.jpg").exists());
        assert_eq!(std::fs::read(&media).unwrap(), original);
        let _ = std::fs::remove_dir_all(&base);
    }
}
