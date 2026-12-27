//! Album-mode organizer planning, split sides and shared covers.

use super::*;

pub(super) fn cue_album_valid(members: &[&Track]) -> std::result::Result<(), String> {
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

pub(super) fn build_album_plan(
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

fn plan_uniform_track_moves<F>(
    group: &album::AlbumGroup<'_>,
    source_dir: &Path,
    target_dir: &Path,
    uniform_instrumental: bool,
    existing_paths: &HashSet<String>,
    tag_plan: &F,
) -> std::result::Result<(Vec<TrackPathMove>, Vec<PlannedTagWrite>), String>
where
    F: Fn(&Path, &Path, &str) -> std::result::Result<Option<PlannedTagWrite>, TagPlanError>,
{
    let mut track_moves = Vec::with_capacity(group.tracks.len());
    let mut planned_tags: Vec<PlannedTagWrite> = Vec::new();
    let mut tag_targets: HashMap<PathBuf, String> = HashMap::new();
    for track in &group.tracks {
        let media_old = track.media().to_string();
        let media_old_path = Path::new(&media_old);
        let new_media_path = if target_dir == source_dir {
            media_old_path.to_path_buf()
        } else {
            let Ok(relative_media) = media_old_path.strip_prefix(source_dir) else {
                return Err(format!("无法映射媒体路径：{media_old}"));
            };
            target_dir.join(relative_media)
        };
        if !path_within_os_limit(&new_media_path) {
            return Err(format!(
                "目标路径超过系统长度上限：{}",
                new_media_path.display()
            ));
        }
        let new_media = new_media_path.to_string_lossy().into_owned();
        if uniform_instrumental {
            let desired = instrumental_album_title(&track.album, source_dir);
            if let Some(existing) = tag_targets.get(media_old_path) {
                if existing != &desired {
                    return Err(format!(
                        "同一媒体的专辑标签目标冲突：{}（{existing} / {desired}）",
                        media_old
                    ));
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
                        return Err(error.to_string());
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
            return Err(format!("无法映射曲目路径：{}", track.path));
        };
        if new_path != track.path && existing_paths.contains(&new_path) {
            return Err(format!("数据库已存在目标路径：{new_path}"));
        }
        if track.media_path.is_some()
            && new_media != media_old
            && existing_paths.contains(&new_media)
        {
            return Err(format!("数据库已存在目标媒体路径：{new_media}"));
        }
        let media_pair = track
            .media_path
            .as_ref()
            .filter(|_| new_media != media_old)
            .map(|_| (media_old.clone(), new_media.clone()));
        let (old_album, new_album) = if uniform_instrumental {
            let new_title = instrumental_album_title(&track.album, source_dir);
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
            && let Ok(relative_cover) = Path::new(cover).strip_prefix(source_dir)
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
    Ok((track_moves, planned_tags))
}

pub(super) fn build_album_plan_filtered(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
    scope_path: Option<&str>,
    merge_existing: bool,
) -> Result<BuiltPlan> {
    let snapshot = db.organizer_snapshot()?;
    let existing_paths: HashSet<String> = snapshot
        .tracks
        .iter()
        .map(|track| track.path.clone())
        .collect();
    let tracks: Vec<Track> = snapshot
        .tracks
        .into_iter()
        .filter(|track| !track.is_reference())
        .collect();
    let vocal_map: HashMap<&str, &VocalEntry> = snapshot
        .vocals
        .iter()
        .map(|entry| (entry.path.as_str(), entry))
        .collect();
    let album_rows = snapshot.album_rows;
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

    let mut entries = Vec::with_capacity(groups.len());
    let mut file_moves: Vec<PlannedMove> = Vec::new();
    let mut album_moves: Vec<PlannedAlbumMove> = Vec::new();
    let mut album_deletes: Vec<AlbumKeyDelete> = Vec::new();
    let mut cleanup_dirs: Vec<String> = Vec::new();
    let mut rollback_cleanup_dirs: Vec<String> = Vec::new();
    let mut planned_targets: HashSet<String> = HashSet::new();
    let album_dirs: HashSet<PathBuf> = groups.iter().map(|group| group.dir.clone()).collect();

    let tag_tasks = collect_tag_probe_tasks(&groups, roots, &vocal_map, scope_path);
    let probe_map = resolve_tag_probes(db, &tag_tasks);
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

            let (track_moves, planned_tags) = match plan_uniform_track_moves(
                group,
                &source_dir,
                &target_dir,
                uniform_instrumental,
                &existing_paths,
                &tag_plan,
            ) {
                Ok(planned) => planned,
                Err(reason) => {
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
            };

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
        let (mut sides, side_error) = plan_split_side_moves(
            &root,
            &base_relative,
            &source_dir,
            &existing_paths,
            &vocal_tracks,
            &instrumental_tracks,
            &tag_plan,
        );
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
        plan_shared_covers(
            &mut sides,
            &source_dir,
            &cover_files,
            merge_existing,
            source_stays,
        );

        let local_targets =
            match validate_split_sides(&sides, &source_dir, merge_existing, &planned_targets) {
                Ok(local_targets) => local_targets,
                Err(reason) => {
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
            };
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

    let cascade = plan_reference_cascade(db, &file_moves, &album_moves)?;
    if !cascade.track_moves.is_empty() {
        if let Some(first) = file_moves.first_mut() {
            first.tracks.extend(cascade.track_moves.clone());
        } else if let Some(first) = album_moves.first_mut() {
            first.tracks.extend(cascade.track_moves.clone());
        }
    }
    Ok(finish_album_plan(
        entries,
        file_moves,
        album_moves,
        album_deletes,
        cleanup_dirs,
        rollback_cleanup_dirs,
        cascade.manifests,
        cascade.relocates,
    ))
}

#[allow(clippy::too_many_arguments)]
fn finish_album_plan(
    entries: Vec<crate::api::dto::OrganizePlanEntry>,
    file_moves: Vec<PlannedMove>,
    album_moves: Vec<PlannedAlbumMove>,
    album_deletes: Vec<AlbumKeyDelete>,
    cleanup_dirs: Vec<String>,
    rollback_cleanup_dirs: Vec<String>,
    reference_manifests: Vec<OrganizeManifestCheckpoint>,
    reference_relocates: Vec<ReferenceRelocate>,
) -> BuiltPlan {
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
        &reference_manifests,
        &reference_relocates,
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
    BuiltPlan {
        mode: OrganizeMode::Album,
        public,
        moves: file_moves,
        album_moves,
        album_deletes,
        cleanup_dirs,
        rollback_cleanup_dirs,
        reference_manifests,
        reference_relocates,
    }
}
