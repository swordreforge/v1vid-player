//! Per-folder final metadata plan resolution.

use super::*;

#[allow(clippy::too_many_arguments)]
fn resolve_entry_covers(
    folder: &Group,
    options: &MetadataPlanOptions,
    client: Option<&OnlineClient>,
    best: Option<&AlbumCandidate>,
    album_level: bool,
    local_cover_candidate: Option<(PathBuf, &'static str)>,
    cover_missing: bool,
    cover_mode_allowed: bool,
    progress: &mut dyn FnMut(ProgressUpdate),
) -> (Option<PlannedCover>, Option<PlannedSidecar>) {
    let local_cover_present = local_cover_candidate.is_some();
    let best_for_cover = best;
    let best = &best_for_cover;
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
    (cover_for_entry, sidecar)
}

struct FilePlanContext<'a> {
    probed: &'a [ProbedFile],
    cue: bool,
    options: &'a MetadataPlanOptions,
    context_artist: &'a str,
    context_album: &'a str,
    best: Option<&'a AlbumCandidate>,
    best_tracks: Option<&'a [CandidateTrack]>,
    source: MetadataSource,
    acoustid_per_file: &'a HashMap<String, crate::metadata::providers::AcoustidMatch>,
    album_level: bool,
    single_long: bool,
    pairs: &'a HashMap<usize, usize>,
    cover_for_entry: Option<&'a PlannedCover>,
    sidecar: Option<&'a PlannedSidecar>,
    year: Option<String>,
}

fn plan_folder_files(
    context: FilePlanContext<'_>,
    warnings: &mut Vec<String>,
) -> (Vec<MetadataFilePlan>, Vec<PlannedFile>, usize, bool) {
    let FilePlanContext {
        probed,
        cue,
        options,
        context_artist,
        context_album,
        best,
        best_tracks,
        source,
        acoustid_per_file,
        album_level,
        single_long,
        pairs,
        cover_for_entry,
        sidecar,
        year,
    } = context;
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
            context_album,
            context_artist,
            year.clone(),
            options,
        );
        let changes = if album_level {
            let tracks = best_tracks;
            let track = if single_long {
                None
            } else {
                pairs
                    .get(&index)
                    .and_then(|track_index| tracks.and_then(|tracks| tracks.get(*track_index)))
            };
            let candidate = best.expect("album_level implies candidate");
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
                if let Some(candidate) = best {
                    let album_ok = probed.len() > 2
                        || sim(&base_title(&candidate.album), &base_title(context_album)) >= 0.5;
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
        if let Some(cover) = cover_for_entry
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
            if let Some(cover) = cover_for_entry {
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
    (public_files, planned_files, file_changes, unsupported_seen)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn finalize_entry(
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

    let (cover_for_entry, sidecar) = resolve_entry_covers(
        folder,
        options,
        client,
        best.as_ref(),
        album_level,
        local_cover_candidate,
        cover_missing,
        cover_mode_allowed,
        progress,
    );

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
    let (mut public_files, planned_files, file_changes, unsupported_seen) = plan_folder_files(
        FilePlanContext {
            probed,
            cue,
            options,
            context_artist: &context_artist,
            context_album: &context_album,
            best: best.as_ref(),
            best_tracks: best_tracks.as_deref(),
            source,
            acoustid_per_file: &acoustid_per_file,
            album_level,
            single_long,
            pairs: &pairs,
            cover_for_entry: cover_for_entry.as_ref(),
            sidecar: sidecar.as_ref(),
            year: year.clone(),
        },
        &mut warnings,
    );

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

pub(super) fn candidate_dto(candidate: &AlbumCandidate) -> MetadataCandidate {
    MetadataCandidate {
        artist: candidate.artist.clone(),
        album: candidate.album.clone(),
        date: candidate.date.clone(),
        cover_source: candidate.cover.clone(),
        track_count: candidate.track_count,
    }
}
