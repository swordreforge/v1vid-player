//! Mix album split-side mapping, shared covers and target validation.

use super::*;

pub(super) struct SplitSidePlan<'a> {
    pub(super) class: VocalClass,
    pub(super) category: &'static str,
    pub(super) tracks: Vec<&'a Track>,
    pub(super) target_dir: PathBuf,
    pub(super) target_text: String,
    pub(super) files: Vec<PlannedFile>,
    pub(super) track_moves: Vec<TrackPathMove>,
    pub(super) tags: Vec<PlannedTagWrite>,
    pub(super) companions: Vec<OrganizePlanFile>,
    pub(super) bytes: u64,
}

pub(super) fn plan_split_side_moves<'a, F>(
    root: &Path,
    base_relative: &Path,
    source_dir: &Path,
    existing_paths: &HashSet<String>,
    vocal_tracks: &[&'a Track],
    instrumental_tracks: &[&'a Track],
    tag_plan: &F,
) -> (Vec<SplitSidePlan<'a>>, Option<String>)
where
    F: Fn(&Path, &Path, &str) -> std::result::Result<Option<PlannedTagWrite>, TagPlanError>,
{
    let mut sides: Vec<SplitSidePlan<'_>> = Vec::new();
    if !vocal_tracks.is_empty() {
        let target_dir = root
            .join(CATEGORY_VOCAL)
            .join(vocal_relative(base_relative));
        sides.push(SplitSidePlan {
            class: VocalClass::Vocal,
            category: CATEGORY_VOCAL,
            tracks: vocal_tracks.to_vec(),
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
            .join(instrumental_relative(base_relative));
        sides.push(SplitSidePlan {
            class: VocalClass::Instrumental,
            category: CATEGORY_INSTRUMENTAL,
            tracks: instrumental_tracks.to_vec(),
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
                let Ok(relative_media) = media_old_path.strip_prefix(source_dir) else {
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
                let desired = instrumental_album_title(&track.album, source_dir);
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
                let new_title = instrumental_album_title(&track.album, source_dir);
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
                && let Ok(relative_cover) = Path::new(cover).strip_prefix(source_dir)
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
    (sides, side_error)
}

pub(super) fn plan_shared_covers(
    sides: &mut [SplitSidePlan<'_>],
    source_dir: &Path,
    cover_files: &[PathBuf],
    merge_existing: bool,
    source_stays: bool,
) {
    let merging_cover_targets = merge_existing
        && sides
            .iter()
            .any(|side| side.target_dir != source_dir && path_exists(&side.target_dir));
    if merging_cover_targets {
        for side in sides.iter_mut() {
            if side.target_dir == source_dir {
                continue;
            }
            let target_dir_exists = path_exists(&side.target_dir);
            if target_dir_exists && !side.target_dir.is_dir() {
                continue;
            }
            for cover in cover_files {
                let Ok(relative_cover) = cover.strip_prefix(source_dir) else {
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
            for side in sides.iter_mut() {
                if side.target_dir == source_dir {
                    continue;
                }
                for cover in cover_files {
                    let Ok(relative_cover) = cover.strip_prefix(source_dir) else {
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
            for cover in cover_files {
                let Ok(relative_cover) = cover.strip_prefix(source_dir) else {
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
}

pub(super) fn validate_split_sides(
    sides: &[SplitSidePlan<'_>],
    source_dir: &Path,
    merge_existing: bool,
    planned_targets: &HashSet<String>,
) -> std::result::Result<HashSet<String>, String> {
    let mut local_targets: HashSet<String> = HashSet::new();
    let mut conflict_reason: Option<String> = None;
    for side in sides {
        if side.target_dir != source_dir {
            if !path_within_os_limit(&side.target_dir) {
                conflict_reason = Some(format!("目标路径超过系统长度上限：{}", side.target_text));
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
            if planned_targets.contains(&target_text) || !local_targets.insert(target_text.clone())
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
        Err(reason)
    } else {
        Ok(local_targets)
    }
}
