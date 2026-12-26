//! Online candidate search, scoring and change proposals.

use super::*;

pub(super) fn search_candidates(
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
pub(super) fn choose_best(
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

pub(super) fn propose_online_changes(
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
