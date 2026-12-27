//! Legacy per-media-file organizer planning.

use super::*;

pub(super) fn build_file_plan(
    db: &Db,
    roots: &[PathBuf],
    playback_status: PlaybackStatus,
    current_track: Option<&Track>,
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
    let cascade = plan_reference_cascade(db, &moves, &[])?;
    if !cascade.track_moves.is_empty()
        && let Some(first) = moves.first_mut()
    {
        first.tracks.extend(cascade.track_moves.clone());
    }
    let space_ok = space_error.is_none();
    let token = plan_token(
        OrganizeMode::File,
        &entries,
        &moves,
        &[],
        &[],
        &cascade.manifests,
        &cascade.relocates,
    );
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
        reference_manifests: cascade.manifests,
        reference_relocates: cascade.relocates,
    })
}
