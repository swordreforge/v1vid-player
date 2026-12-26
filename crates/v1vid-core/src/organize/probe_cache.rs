//! Organizer tag-probe cache and embedded album-tag planning.

use super::*;

#[derive(Clone)]
pub(super) struct TagProbeInfo {
    pub(super) format: String,
    pub(super) readable: bool,
    pub(super) album: Option<String>,
    pub(super) error: Option<String>,
}

#[derive(Debug)]
pub(super) enum TagPlanError {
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

pub(super) fn plan_album_tag_write_from_probe(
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

pub(super) fn plan_album_tag_write(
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

pub(super) fn tag_temp_path(path: &Path, journal_id: &str, index: usize) -> PathBuf {
    crate::metadata::util::temp_sibling(path, &format!("org-tag-{journal_id}-{index}"))
}

pub(super) type TagProbeTask = ((PathBuf, String), PathBuf, PathBuf, String);

pub(super) fn collect_tag_probe_tasks(
    groups: &[album::AlbumGroup<'_>],
    roots: &[PathBuf],
    vocal_map: &HashMap<&str, &VocalEntry>,
    scope_path: Option<&str>,
) -> Vec<TagProbeTask> {
    // Instrumental album/side moves need real tag probes, and tag rewrites
    // need a full-content CAS hash. Compute those once, in parallel, before
    // the deterministic planning loop walks the groups; the loop then only
    // merges the cached results (no repeated file reads).
    let mut tag_tasks: Vec<((PathBuf, String), PathBuf, PathBuf, String)> = Vec::new();
    let mut seen_tag_tasks: HashSet<(PathBuf, String)> = HashSet::new();
    for group in groups {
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
    tag_tasks
}

pub(super) fn resolve_tag_probes(
    db: &Db,
    tag_tasks: &[TagProbeTask],
) -> HashMap<PathBuf, TagProbeInfo> {
    let cached_probes = if tag_tasks.is_empty() {
        HashMap::new()
    } else {
        db.organize_probe_cache().unwrap_or_default()
    };
    let mut probe_map: HashMap<PathBuf, TagProbeInfo> = HashMap::new();
    let mut probe_misses: Vec<PathBuf> = Vec::new();
    let mut seen_probe_paths: HashSet<PathBuf> = HashSet::new();
    for (_, source, _, _) in tag_tasks {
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
    probe_map
}
